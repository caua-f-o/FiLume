# Estudo do NAPS2: como ele digitaliza e o que aproveitar

Estudo de dezembro de 2026. Foram lidos o código-fonte oficial (repositório `cyanfish/naps2`, versão de 05/12/2026), a biblioteca de WIA dele (`cyanfish/naps2-wia`) e a pasta `engines/naps2` que já distribuímos.

Não foi preciso descompilar nada: o NAPS2 é código aberto.

## Licenças

| Peça | Licença | Uso no FiLume (GPL-3.0) |
|---|---|---|
| NAPS2 (aplicativo e SDK) | GPL-2.0 ou posterior | Podemos portar a lógica, citando a origem |
| NAPS2.Wia (a camada de WIA) | MIT | Livre, com o aviso de copyright |
| NAPS2.NTwain (a camada de TWAIN) | MIT | Livre, com o aviso de copyright |
| `twaindsm.dll` (gerenciador TWAIN) | LGPL-2.1 | Carregar dinamicamente (como já fazemos com outras DLLs) |
| `naps2_jpeg.dll` (jpegli, do Google) | BSD-3-Clause | Carregar dinamicamente |

## 1. Arquitetura

```
NAPS2.Console / NAPS2 (janela)
 └ ScanController ── escolhe o "driver" e recebe uma página por vez
    ├ WiaScanDriver      → NAPS2.Wia (C#) → COM do Windows (WIA 1.0 e 2.0)
    ├ TwainScanDriver    → processo NAPS2.Worker.exe de 32 bits → NTwain → twaindsm.dll (32 bits)
    ├ EsclScanDriver     → HTTP (eSCL / AirScan)
    └ SaneScanDriver     → Linux
 └ RemotePostProcessor ── por página: P&B, recorte/esticar ao papel, página em branco,
                          brilho/contraste, girar o verso no duplex, endireitar, recorte
                          automático, correção, código de barras, miniatura
 └ armazenamento ── cada página vira JPEG ou PNG (o menor) num arquivo temporário
 └ PdfExporter ── embute o JPEG direto no PDF (sem recomprimir) quando a página não foi editada
```

### WIA

Arquivos: `WiaScanDriver.cs`, `NAPS2.Wia/*`.

- **WIA 2.0 por padrão.** Se o driver recusar com `E_INVALIDARG`, tenta de novo com WIA 1.0, que é mais antigo e mais aceito.
- **Escolha do item:** no WIA 2.0 o aparelho tem filhos "Flatbed" e "Feeder". Usa o do papel pedido ou, na falta, o primeiro. No WIA 1.0 há um único filho, "Scan".
- **Propriedades:**
  - fonte: `DOCUMENT_HANDLING_SELECT`, com mesa, alimentador ou duplex;
  - páginas: `IPS_PAGES = 0`, que no alimentador significa "todas";
  - cor: `IPA_DATATYPE` = 0 P&B, 2 cinza, 3 cor;
  - dpi: `XRES`/`YRES` com o **valor mais próximo aceito**, respeitando lista ou faixa com passo;
  - área: `XEXTENT`/`YEXTENT`/`XPOS` calculados do tamanho do papel e **limitados à área máxima** do aparelho (`IPS_MAX_*_SIZE`), com alinhamento esquerda, centro ou direita;
  - brilho e contraste convertidos da escala -1000..1000 para a faixa do aparelho.
- **Cada propriedade é gravada separadamente, e um erro em uma não interrompe a digitalização** (`SafeSetProperty`). É um dos segredos de funcionar com tantos aparelhos: o que o driver não aceita é simplesmente ignorado.
- **Transferência WIA 2.0:** `IWiaTransfer::Download` com um callback. Para cada página, o WIA pede um fluxo (`GetNextStream`), e o NAPS2 entrega um fluxo em memória (`SHCreateMemStream`). No fim da página (`END_OF_STREAM`), o fluxo tem um arquivo de imagem completo, em BMP, PNG, JPEG ou TIFF conforme o driver, e é decodificado e passado adiante. O NAPS2 não fixa o formato no WIA 2.0.
- **Transferência WIA 1.0:** `idtGetBandedData` com buffer duplo de 256 KB. Os dados chegam em faixas, e o NAPS2 monta o BMP sozinho, escrevendo o cabeçalho de arquivo que o WIA não manda. No alimentador, chama `Download` em laço até receber `PAPER_EMPTY`.
- **Exceções conhecidas:**
  - código `0x00210001` (não documentado) = "não há mais páginas", ignorar;
  - fluxo vazio = ignorar a página;
  - fluxo que não decodifica = erro de comunicação;
  - alimentador sem nenhuma página = "alimentador vazio";
  - nome "No friendly name" = mostrar "Scanner desconhecido".
- **Cancelar:** o callback devolve `S_FALSE` (1) e o WIA para.
- **Erros traduzidos** (`WiaScanErrors.cs`): sem papel `0x80210003`, papel preso `…02`, desligado `…05`, ocupado `…06`, aquecendo `…07`, comunicação `…0A`, tampa aberta `…16`, aparelho não encontrado `…15`.

### TWAIN

Arquivos: `TwainScanRunner.cs`, `TwainImageProcessor.cs`, `LocalTwainController.cs`.

- **Por padrão roda num processo separado de 32 bits** (`NAPS2.Worker.exe`), porque quase todos os drivers TWAIN são de 32 bits. O TWAIN de 64 bits é opção avançada ("NewX64"). Portanto, para nós **o auxiliar de 32 bits é o caminho principal do TWAIN**, não uma exceção.
- **Usa o `twaindsm.dll` moderno.** Se ele não encontrar nenhum aparelho, tenta o antigo do Windows (`twain_32.dll`).
- **Esconde os aparelhos "WIA-…"**, que são o WIA disfarçado de TWAIN; esses vão pelo WIA direto.
- **Máquina de estados do TWAIN** (estados 1 a 7):
  - abre a sessão com uma janela oculta e um laço de mensagens;
  - abre a fonte, configura e habilita sem interface (`NoUI`, sem modal);
  - recebe `TransferReady` e `DataTransferred` por página;
  - termina quando a fonte se desabilita.
  - **Cancelar no estado 5** espera o próximo `TransferReady` e cancela ali; em outros estados força a descida (`ForceStepDown`). Fazer isso no estado 5 faz alguns scanners mostrarem erro.
- **Transferência "Memory" por padrão:** recebe faixas de linhas, com colunas, linhas, deslocamentos e bytes por linha, e monta a imagem.
  - Se a imagem real for maior que a anunciada, realoca (dobrando) e no fim corta ao tamanho real.
  - Correção para Kyocera: quando `Columns` vem 0, calcula a partir dos bytes por linha.
  - Para Kyocera Ecosys, usa a transferência "Native" (DIB inteiro).
- **Configuração:**
  - `CAP_INDICATORS = falso`, sem a janela de progresso do driver;
  - alimentador e duplex ligados ou desligados conforme a fonte;
  - "Automático" usa `CAP_AUTOMATICSENSEMEDIUM` ou, se o alimentador tem papel, o alimentador;
  - tipo de pixel e profundidade;
  - área em polegadas (`ImageLayout.Frame`) com alinhamento;
  - brilho e contraste (mesma escala -1000..1000);
  - dpi com o valor mais próximo da lista.
- **Erros:** `OperationError` = o driver já mostrou a mensagem (não repetir); `PaperJam`; `CheckDeviceOnline` = desligado (antes de abrir) ou falha de comunicação (depois).

### Depois de cada página

Arquivos: `RemotePostProcessor.cs`, `ScanController.cs`.

- Pode fazer, nesta ordem: forçar P&B, recortar ou esticar ao tamanho do papel, reduzir a escala, descartar página em branco (limiar de branco e de cobertura), brilho e contraste, **girar 180° o verso no duplex** (opção), girar, **endireitar** (Hough, ±20°, passo 0,2°), **recorte automático** pelas bordas, correção, código de barras e miniatura.
- **Tudo isso roda dentro do callback da digitalização, em série, uma página por vez.** O OCR, se ligado, é iniciado em segundo plano já durante a digitalização.
- **Estimativa de progresso:** para drivers que não informam progresso, guarda quanto as digitalizações anteriores levaram (tempo fixo + taxa) e anima a barra com isso.

### Armazenamento e PDF

Arquivos: `ScanningContext.cs`, `ImageExportHelper.cs`, `PdfExporter.cs`, `JpegliCodec.cs`.

- **Cada página é gravada no disco temporário logo que chega**, no formato menor: PNG se for P&B de 1 bit, JPEG para cor e cinza. Na dúvida, grava os dois e fica com o menor. Assim a memória não cresce num lote grande.
- **O JPEG é feito pelo jpegli** (`naps2_jpeg.dll`), que gera arquivos bem menores que os codificadores comuns na mesma qualidade.
- **Ao gerar o PDF, uma página JPEG que não foi editada é copiada como está** (`DirectJpegEmbedder`), sem decodificar e recomprimir. As outras passam por um pipeline paralelo (renderizar → OCR → gravar).

## 2. Por que o NAPS2 parece tão rápido

1. A janela já está aberta: o .NET já carregou e já compilou o código. Não há o custo de abrir o `NAPS2.Console` a cada clique, que é o que o FiPDF paga hoje.
2. Cada página aparece assim que sai do scanner.
3. A página vai para o disco já comprimida e é copiada sem recompressão para o PDF.
4. É robusto porque é tolerante: grava cada propriedade separadamente e ignora as recusas, ajusta dpi e área ao que o aparelho aceita, e cai para o WIA 1.0 ou para o TWAIN antigo quando o novo falha.

## 3. Onde dá para ser mais rápido que o NAPS2

- **Processar em paralelo com o scanner.** O NAPS2 endireita, comprime e faz a miniatura dentro do callback, em série. Nós passamos a página para outras threads e devolvemos o callback na hora, para o WIA já pedir a próxima.
- **Aproveitar o JPEG do próprio scanner.** No WIA 2.0, muitos drivers entregam JPEG. Se a página não precisa de endireitar nem de ajustes, esses bytes vão direto para o PDF: nenhuma decodificação para gravar (só uma, pequena, para a miniatura).
- **Sem .NET e sem processo extra para o WIA:** tudo no mesmo processo, em C++.
- **Miniatura reduzida já na decodificação.** O libjpeg-turbo decodifica em 1/2, 1/4 ou 1/8 do tamanho, muito mais rápido que decodificar inteiro e reduzir depois.

## 4. O que reaproveitar (peças da pasta `engines/naps2`)

| Peça | Para quê |
|---|---|
| `lib/_win32/twaindsm.dll` | Gerenciador TWAIN do nosso auxiliar de 32 bits |
| `lib/_win64/twaindsm.dll` | TWAIN de 64 bits no próprio processo, para os drivers raros que têm |
| `lib/_win64/naps2_jpeg.dll` | Comprimir as páginas com jpegli (`naps2_jpeg_compress`/`naps2_jpeg_free`: pixels, largura, altura, stride, formato 0=RGB 1=BGR 2=RGBA 3=BGRA 4=cinza, qualidade, dpi). Se faltar, usamos o libjpeg-turbo do núcleo |
| `lib/_win64/tesseract.exe` | OCR (já usamos) |
| `lib/_win64/pdfium.dll` | PDF (já usamos) |

O WIA não precisa de peça nenhuma: é COM do próprio Windows. Portamos a lógica do NAPS2.Wia (MIT) para C++.

## 5. Ajustes no plano (`docs/digitalizacao-direta.md`)

- **S1 (WIA):**
  - WIA 2.0, com queda para o 1.0 em `E_INVALIDARG`;
  - gravação tolerante das propriedades;
  - dpi e área ajustados ao aparelho;
  - fluxo por página aceitando BMP, PNG, JPEG e TIFF;
  - montagem do BMP no WIA 1.0;
  - laço até `PAPER_EMPTY`;
  - todos os casos especiais e erros da seção 1.
- **S2 (pipeline):** callback devolve na hora; endireitar, comprimir (jpegli) e miniaturizar em paralelo; JPEG do driver copiado direto quando possível; página no disco temporário; estimativa de progresso como a do NAPS2.
- **S3 (TWAIN):** o auxiliar de 32 bits é o caminho padrão, com a máquina de estados e o cancelamento no estado 5, transferência Memory com realocação e as correções de Kyocera, queda para o DSM antigo, e aparelhos "WIA-" escondidos.
- **Extras que o NAPS2 tem e o FiPDF ainda não:**
  - descartar páginas em branco;
  - girar o verso no duplex;
  - recorte automático das bordas;
  - recortar ou esticar ao tamanho do papel;
  - brilho e contraste.
  
  Podem entrar como opções do perfil depois do S2.
- **Testes sem scanner:** o NAPS2 testa a lógica com drivers falsos. Faremos o mesmo: um "scanner de mentira" no núcleo que entrega imagens de teste com os mesmos callbacks, para testar o pipeline, o cancelamento e os erros aqui no Linux. O WIA e o TWAIN de verdade só podem ser testados no Windows, com um scanner.
