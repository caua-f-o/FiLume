# Pendências para depois

Itens separados para adicionar mais tarde. Nada aqui está começado.

## Publicação

- Canal de módulos (versão fixa `modulos` no GitHub) e pacote completo para uso sem internet: feitos e testados com o servidor local (`tools/test_updates.sh`). Publicado na V1.1 (pelo site do GitHub, porque esta sessão não pode criar versões) e conferido com `tools/verify_release.sh`: manifesto, SHA-256 de cada módulo e instalação real a partir do GitHub. Os pacotes da página da V1.1 foram renomeados à mão (`FiLume_V1.1.zip`, `FiLume_V1.1_Full_Set.zip`, `FiLume_V1.1_Codigo_Fonte.zip`); os scripts passaram a usar esse padrão.
- O FiPDF não oferece instalar o motor de PDF quando ele falta (os outros apps já oferecem os motores deles). Isso não acontece pela central nem pelo pacote completo, mas vale fazer.

## FiPDF: compressão e digitalização

- Compressão: imagens dentro de padrões de preenchimento (tiling patterns) ainda não são reduzidas de resolução (o Ghostscript reduz). Fontes CFF de CID (CIDFontType0) e Type0 com CMap diferente de Identity não são reduzidas — ficam como estão.
- Compressão: PDFs corrompidos de propósito em que o qpdf e o PDFium leem o conteúdo de jeitos diferentes (dois arquivos de teste do qpdf, `bad39.pdf` e `incremental-3.pdf`) perdem o texto que só o PDFium recupera.
- eSCL: o motor nativo foi testado só com um scanner eSCL simulado (`crates/filume-core/tests/escl_server.py`), sem aparelho real. A busca de scanners eSCL na rede (mDNS) continua pelo NAPS2; o motor nativo é usado quando o perfil tem o IP.

## FiIMG

### U5. Restauração de rostos: feita
- No painel Melhorar resolução, opção "Restaurar rostos" (módulo `engine-faces`).
- Usa RetinaFace (MIT) para achar os rostos, alinhamento FFHQ, GFPGAN v1.4 (Apache-2.0) e máscara elíptica de borda suave.
- Melhorias possíveis:
  - segmentação do rosto (parsing) para a máscara;
  - detectar em blocos rostos muito pequenos em fotos enormes;
  - usar a foto original como fonte do rosto em vez da já ampliada.

## FiMotion: editor de vídeo

Desde a separação, o FiMotion (`apps/filume-motion`) é só o editor. O player, o Dividir, o Comprimir, a legenda automática e a associação de vídeos ficaram no FiPlay (`apps/filume-play`).

Fases de `docs/estudo-opencut.md` (estudo do código do OpenCut; CapCut e Premiere como referências gerais). F0 a F6 estão feitas (legendas automáticas com estilos, SRT/ASS, edição pela transcrição, remoção de pausas, crossfade, LUFS, ducking, redução de ruído, medidor de volume e composto; compositor na placa de vídeo com queda automática para o processador, proxies de 4K/H.265, cache de miniaturas e formas de onda; máscaras prontas e livre com suavizar/expandir/inverter e keyframes, camada de ajuste, 17 modos de mesclagem; keyframes por propriedade com curvas e editor de curvas, além de tela inicial, trilho de categorias, guias de composição, migrações, trilha principal colada, travar trilha, atalhos com perfis, registro de propriedades; ripple, Navalha/Roll/Slip/Slide, J/K/L, I/O com inserir/sobrescrever/levantar/extrair, marcadores e capítulos, congelar, reverso, recuperar áudio, tira de quadros e forma de onda).

Pendências da F0/F1:
- A miniatura do projeto só é gravada ao sair do projeto pelo editor (projetos fechados com o processo encerrado à força ficam sem ela até a próxima vez).
- A data na tela inicial usa o fuso do Windows; em outros sistemas sai em UTC.
- No Xvfb (Linux) os atalhos só chegam com a janela focada à força; no Windows não testado.

Pendências da F2:
- J/L acima de 1× e J para trás andam por busca (sem som); a prévia pode pular quadros em vídeos pesados.
- O reverso gera uma cópia H.264 (crf 16) do trecho: ocupa disco e leva alguns segundos por minuto de vídeo; cópias antigas em `.reversos`/`.quadros` não são apagadas sozinhas.
- Capítulos só em MP4 e MKV (o M4A de "Só áudio" não leva).
- Slide não foi testado arrastando na interface (só no núcleo); nada da F2 testado no Windows.

Pendências da F3:
- Ao dividir no meio de um trecho com curva bezier, as duas partes ficam com a mesma curva (a passagem muda um pouco; com linear fica exata).
- A mini-linha do tempo de keyframes (aba Animar) mostra o clipe inteiro, sem zoom próprio: em clipes longos as chaves próximas ficam juntas (use a linha do tempo principal com zoom).
- "Voltar ao original" e "Zerar ajustes" mudam o valor fixo; numa propriedade animada valem as chaves.
- Nada da F3 testado no Windows.

Pendências da F4:
- Máscara livre: as curvas usam tangentes automáticas (sem alças bezier manuais por ponto) e os pontos não aceitam keyframes (só posição, tamanho, giro, suavizar, expandir e cantos da máscara inteira).
- Sem máscara de texto.
- A camada de ajuste aplica a cor/efeitos ao quadro inteiro e depois recorta pela máscara (resultado certo; custo de quadro inteiro).
- Na edição da máscara na prévia, a alça de canto pode ficar fora da área visível quando a máscara é maior que o clipe (use o painel).
- Nada da F4 testado no Windows.

Pendências da F5:
- A placa de vídeo só foi testada com o rasterizador de software (llvmpipe, OpenGL) do Linux; nada testado no Windows, em DirectX 12 nem numa placa real.
- A prévia lê o quadro da placa de volta para a memória e manda de novo ao egui (sem textura compartilhada).
- O glitch roda na CPU (numa camada de ajuste com glitch, o quadro vai e volta da placa).
- Decodificação e codificação continuam no processador (sem NVDEC/QSV/NVENC).
- Proxies: só vídeo (o som vem do original); vídeos de taxa variável usam a taxa média.

Pendências da F6:
- O reconhecimento de fala sempre processa o arquivo inteiro (mesmo usando só um trecho); arquivos longos com o modelo "Precisa" levam minutos sem placa de vídeo.
- Legendas: só o destaque da palavra falada (sem animação de entrada palavra a palavra); a trilha de legendas é uma só por vez ao gerar (gerar de novo substitui).
- O crossfade usa a sobra do arquivo além do corte; sem sobra, aquele lado fica em silêncio na transição.
- A redução de ruído prepara o arquivo inteiro na primeira vez (segundos por minuto de áudio).
- O medidor de volume e o *ducking* pela interface não foram vistos funcionando (o teste em Xvfb não tem placa de som; o *ducking* tem teste no núcleo). Selecionar palavras com Shift/Ctrl não foi testado (o xdotool não passa os modificadores).
- Nada da F6 testado no Windows.

Pendências da E2, que entram nessas fases:
- ~~O áudio não faz crossfade nas transições (F6).~~ Feito na F6.
- ~~Os efeitos rodam só no processador, sem GPU (F5).~~ Feito na F5.

Ainda sem fase: texto para fala (Piper) e remoção de fundo de vídeo (pode reaproveitar o `engine-matte`); encoder de hardware (NVENC, QSV, AMF), GIF e corte vertical inteligente.
