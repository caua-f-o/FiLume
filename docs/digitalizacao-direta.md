# Digitalizar direto no FiPDF, sem o NAPS2.Console

Investigação de dezembro de 2026. Pergunta: o FiPDF pode conversar com o scanner sozinho, reaproveitando o que já vem do NAPS2, e ficar tão rápido quanto o NAPS2 (ou mais)?

**Resposta: sim.** O que deixa o FiPDF lento não é o scanner. É o caminho em volta dele.

## 1. Como funciona hoje

A cada clique em Digitalizar (`core/src/naps2.cpp`, `apps/filume-pdf/src/profiles_ui.rs`):

1. **Abre um processo novo do `NAPS2.Console.exe`.** É .NET autocontido: carrega cerca de 150 MB de bibliotecas, compila o código na hora (JIT), monta o contêiner de dependências e lê a configuração. Isso leva segundos a frio. O pré-aquecimento só ajuda a partir da 2ª vez e nem sempre, já que o antivírus examina tudo de novo.
2. **Abre o scanner** (WIA ou TWAIN) e recebe as páginas.
3. **Só no fim do lote, comprime cada página em JPEG e grava um PDF** (PdfSharp) no disco temporário.
4. **O processo termina.** O FiPDF abre esse PDF com o pdfium e decodifica de novo cada JPEG para gerar as miniaturas.
5. Enquanto isso, a tela mostra só "Digitalizando…". Num alimentador de 30 folhas, nenhuma página aparece até a última ser lida e o PDF ser escrito.

O NAPS2 "de janela" parece muito mais rápido porque não tem os passos 1, 3 e 4: ele já está aberto e mostra cada página assim que ela chega.

Isso também afeta a qualidade: a página já chega comprimida em JPEG pelo NAPS2. Se depois for girada, endireitada ou ajustada, ela é recomprimida ao salvar (2ª perda).

## 2. O que dá para reaproveitar do NAPS2

A pasta `engines/naps2` tem:

| Peça | O que é | Uso direto pelo FiPDF |
|---|---|---|
| `lib/_win64/twaindsm.dll` e `lib/_win32/twaindsm.dll` | Gerenciador TWAIN oficial, nativo (C) | Sim: carregar e chamar `DSM_Entry` |
| `lib/NAPS2.Wia.dll` | Camada .NET sobre o WIA do Windows | Não diretamente, mas o WIA é COM nativo e o C++ fala com ele sem .NET |
| `lib/NAPS2.Worker.exe` | Processo de 32 bits para drivers TWAIN antigos | A mesma ideia vira um auxiliar nosso, pequeno, em C++ |
| `lib/_win64/tesseract.exe` | OCR | Já usamos |
| `lib/_win64/pdfium.dll` | PDF | Já usamos |

O NAPS2 é GPL-2.0 ou posterior, compatível com a GPL-3.0 do FiLume. Dá para estudar a lógica dele (tratamento de erros de WIA e TWAIN, duplex, alimentador vazio, tamanhos de papel) e portar para C++, citando a origem.

## 3. Proposta: motor de digitalização nativo no núcleo C++

```
FiPDF ──(callback por página)── núcleo C++ ── WIA 2.0 (COM, no mesmo processo)
                                          ├── TWAIN 64 bits (twaindsm.dll, no mesmo processo)
                                          ├── TWAIN 32 bits → filume-scan32.exe (pipe), só se preciso
                                          └── eSCL / rede (já existe: escl.cpp)
```

- **Sem processo novo e sem .NET.** O scanner é aberto pelo próprio FiPDF. A sessão fica aberta por alguns minutos para a próxima digitalização começar na hora, como no NAPS2 de janela.
- **Página por página.** Cada página entra na bandeja assim que sai do scanner (miniatura imediata) e dá para cancelar no meio do lote.
- **Processamento em paralelo com o scanner.** Enquanto a folha seguinte é puxada, a anterior é endireitada (já temos `deskew.cpp`), comprimida e miniaturizada em outras threads. Hoje tudo acontece em série, depois do lote.
- **Comprimir uma vez só.** A página é comprimida em JPEG (libjpeg-turbo, que já está no núcleo) na qualidade do perfil logo que chega, e esses bytes vão direto para o PDF ao salvar, sem decodificar e recomprimir. Salvar fica quase instantâneo, e girar 90° no PDF não perde qualidade. Só endireitar ou ajustar recomprime, a partir da imagem original guardada temporariamente.
- **Memória:** uma página A4 colorida em 300 dpi tem cerca de 26 MB sem compressão. Por isso cada página é comprimida logo e a original vai para um arquivo temporário. Um lote de 200 páginas não estoura a memória.
- **NAPS2 continua de reserva.** Opção "Motor de digitalização: Automático / NAPS2" no perfil. Se o motor nativo falhar com um scanner, o perfil volta ao NAPS2 com um aviso. OCR e e-mail continuam como estão.

### Ganho esperado

O tempo do scanner é o mesmo. O resto:

| Etapa | Hoje | Nativo |
|---|---|---|
| Começar (processo, .NET, configuração) | ~2–8 s a frio, ~1–2 s depois | ~0 (scanner já aberto) a ~0,5 s |
| Ver a 1ª página | depois do lote inteiro | assim que ela sai do scanner |
| Pós-processamento (JPEG, PDF, reabrir, miniaturas) | em série, depois do lote | em paralelo, durante o lote |
| Salvar | copia as páginas do PDF temporário | grava os JPEG prontos |

Os números de "hoje" são estimativas: sem Windows e sem scanner aqui, não dá para medir. O FiPDF já grava os tempos reais em `%TEMP%\FiLume-desempenho.log` (linhas "NAPS2 digitalizar…"). Esse arquivo, enviado de um computador com scanner, mostra quanto do tempo é do NAPS2.

## 4. Etapas

- **S1. WIA nativo** (`core/src/scan_wia.cpp`): listar dispositivos, mesa/alimentador/duplex, cor/cinza/P&B, dpi, tamanho de papel, transferência em fluxo com callback por página, cancelar, erros traduzidos (alimentador vazio, papel preso, tampa aberta, scanner ocupado ou desligado). É o caminho da maioria dos scanners atuais no Windows.
- **S2. Pipeline de páginas** (núcleo + FiPDF): fila com endireitar, JPEG e miniatura em paralelo; páginas "pré-comprimidas" no `PdfWriter` (passar os bytes JPEG direto, `DCTDecode`); página entrando na bandeja durante o lote; botão Parar.
- **S3. TWAIN nativo** (`core/src/scan_twain.cpp`): `twaindsm.dll` de 64 bits no processo, com janela oculta e laço de mensagens. Para drivers só de 32 bits, um auxiliar `filume-scan32.exe` (C++ i686, poucas centenas de KB) que fala com o FiPDF por pipe.
- **S4. Reserva e migração:** os perfis atuais continuam valendo (mesmos campos), com escolha automática do motor e queda para o NAPS2 em caso de falha.
- **S5. Testes:** um scanner virtual WIA/TWAIN para os testes automáticos (o TWAIN tem a fonte de exemplo "TWAIN2 FreeImage Software Scanner"), mais testes em scanners reais seus. Comparar os tempos com o NAPS2 de janela usando o log de desempenho.

## 5. Riscos e limitações

- **Não dá para testar aqui:** não há Windows nem scanner neste ambiente. O código compila de forma cruzada, mas o comportamento com scanners reais só pode ser testado aí, por isso o NAPS2 fica de reserva.
- **Drivers variam muito.** O NAPS2 tem anos de exceções por modelo. O motor nativo começa pelo caminho comum, e os casos estranhos usam o NAPS2 até serem tratados.
- **TWAIN de 32 bits** exige o auxiliar separado (S3). Só é necessário para scanners antigos sem driver de 64 bits.
