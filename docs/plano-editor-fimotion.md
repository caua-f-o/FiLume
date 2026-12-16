# Plano: editor de vídeo do FiMotion

Base: a pesquisa em `docs/pesquisa-clipchamp.md`, feita em dez/2026 só com páginas públicas.
Situação: plano para depois; nada deste documento foi implementado ainda.

> Atualização (dez/2026): as fases E3–E5 abaixo foram substituídas pelas fases F0–F6 de `docs/estudo-opencut.md`, que reorganizam o trabalho a partir do estudo do código do OpenCut, com o CapCut e o Premiere como referências gerais. E0–E2 continuam valendo como histórico do que foi feito. F0 (tela inicial, trilho de categorias, guias de composição) e F1 (migrações, trilha principal colada, travar trilha, registro de ações e atalhos, registro de propriedades) foram feitas em dez/2026.

> Atualização: o FiMotion agora é um app só de editor. O player e as ferramentas rápidas (Dividir, Comprimir, legendas) passaram para o FiPlay, cujo "Editar" abre o vídeo no FiMotion. Onde este plano fala do "FiMotion completo" ou do player, leia FiPlay.

## 1. Objetivo e posicionamento

Ter um editor que faça o que o Clipchamp faz no dia a dia (montar, cortar, texto, transições, música, legendas, exportar). Ele deve aproveitar os pontos fracos do Clipchamp em vez de copiá-lo:

| Clipchamp | FiMotion |
|---|---|
| Roda no navegador (só Chrome/Edge); fica lento com 4K e projetos longos | Nativo (C++/Rust), decodificação por hardware via FFmpeg, prévia em resolução reduzida (proxy) |
| Exporta só MP4 a 30 fps, sem controle de qualidade, e o arquivo fica maior que o original | Fps original ou escolhido; qualidade e tamanho-alvo com o mesmo motor do Comprimir; MP4/MKV/WebM; H.264/H.265 |
| Sem keyframes, reverso, congelar quadro ou ripple delete | Esses quatro entram já na primeira versão "completa" (fase E3) |
| Legendas automáticas na nuvem | Legendas automáticas locais (whisper, que já temos), exportadas em SRT ou gravadas no vídeo |
| 4K e boa parte do stock são pagos | Tudo local e grátis; sem biblioteca de stock (exigiria licenças e servidor) |
| Projeto e mídia sem cópia na nuvem: limpar o cache pode exigir reapontar os arquivos | Projeto em arquivo `.fimotion` (JSON) ao lado da mídia, com caminhos relativos e "reapontar arquivo ausente" |

Fora do escopo, deliberadamente:
- biblioteca de stock e GIPHY;
- gravação de tela e webcam (fica como módulo futuro separado);
- Copilot, geração de vídeo por IA, brand kit e templates online;
- upscaler por IA.

## 2. O que já existe e será reaproveitado

| Peça | Onde | Uso no editor |
|---|---|---|
| FFmpeg 7.1 (avcodec/avformat/swscale/swresample, x264, x265, AAC) carregado sob demanda | `core/src/ffapi.*`, módulo `engine-ffmpeg` | Decodificar quadros para a prévia e codificar a exportação |
| Corte exato (recodifica só as bordas) | `vsplit.cpp` | Exportação rápida quando o projeto é só cortes de um arquivo (sem efeitos) |
| Codificação por qualidade e tamanho-alvo, 2 passagens, áudio | `vcompress.cpp` | Configuração e motor de saída da exportação |
| Player libmpv | `video.cpp` | Prévia dos clipes na biblioteca de mídia (não serve para a timeline composta) |
| Legenda automática (whisper.cpp) | `speech.cpp`, `autosub.rs` | Legendas do projeto |
| Marcas e régua de tempo, painel lateral | `split.rs`, `compress.rs` | Base visual da timeline e dos painéis |
| Módulos baixáveis e atualizáveis | `modules.rs` | O editor é distribuído como módulo, para o FiMotion não ficar pesado |

Para o editor, falta ligar o avfilter? **Não.** Um compositor próprio em C++ é necessário de qualquer jeito para a prévia em tempo real, e os filtros simples (cor, crop, transições) ficam nele. Assim, prévia e exportação desenham exatamente a mesma imagem.

## 3. Arquitetura

```
FiMotion (Rust/egui)
  editor/                        UI: biblioteca de mídia, palco (prévia), timeline, painel de propriedades
    project.rs                   modelo do projeto + desfazer/refazer (comandos) + .fimotion (serde JSON)
    timeline.rs                  desenho e interação da timeline (trilhas, clipes, ímã, zoom)
    stage.rs                     prévia, alças de mover/escalar/girar/recortar no palco
    inspector.rs                 propriedades do item selecionado, keyframes
  filume-core/src/vedit.rs       FFI segura
core/src/vedit/ (C++)
  graph     resolve "o que aparece no tempo t": camadas, transições, keyframes interpolados
  decode    leitores por arquivo (FFmpeg) com cache de quadros e seek preciso; proxies
  compose   compositor RGBA (SIMD; GPU numa fase posterior): transformações, opacidade,
            mesclagem, cor, crop, chroma key, texto (rasterizado), formas
  audio     mixer (volume, fades, keyframes de volume, velocidade com preservação de tom)
  render    exportação: compositor -> swscale -> x264/x265 + AAC -> mux (avformat)
```

**Prévia em tempo real**
- Uma thread C++ toca a timeline. Ela decodifica com antecedência (cache de N quadros por clipe), compõe na resolução da janela e entrega RGBA como o player já faz hoje (`set_target`, quadro pronto, `wake`).
- O áudio sai pelo mixer. Há duas opções:
  - usar o libmpv só como saída de áudio (alimentando PCM), ou
  - usar o WASAPI direto, que tem menos dependências e é a recomendação.
- Arquivos pesados (4K, HEVC 10-bit) ganham um **proxy** automático: uma cópia leve em 540p ou 720p, gerada em segundo plano com o encoder que já temos. A exportação sempre usa o original.

**Modelo do projeto (`.fimotion`, JSON versionado)**
- `canvas`: largura, altura, fps e fundo (cor, degradê, desfoque ou imagem).
- `assets`: caminho relativo, hash rápido e metadados (para reapontar arquivo ausente).
- `tracks`: lista ordenada. Cada trilha tem itens `clip | image | text | shape | audio | caption`.
- Cada item tem:
  - `start`, `in`, `out`, `speed` e `reverse`;
  - `transform` (posição, escala, rotação, crop, flip) e `opacity`;
  - `blend`, `color` (exposição, contraste, saturação, temperatura e matiz), `effects[]`;
  - `fade_in` e `fade_out`, `volume`;
  - `keyframes` por propriedade.
- `transitions`: entre dois itens vizinhos na mesma trilha, com tipo e duração.
- O desfazer e refazer usam o padrão comando (cada ação guarda o inverso), com histórico ilimitado durante a sessão.

## 4. Fases

Cada fase termina com pacote dev, testes e entrega, como nas ferramentas anteriores. As estimativas são relativas: E1 é parecida com Dividir + Comprimir juntos.

### E0. Fundação (sem UI de edição)
- Modelo do projeto, leitura e gravação do `.fimotion`, desfazer/refazer, com testes unitários.
- `core/vedit`: leitor com seek preciso e cache, compositor mínimo (uma camada, escala) e exportação MP4.
- Teste de ouro: compor e exportar, depois comparar quadros por hash ou PSNR com o resultado esperado.

### E1. Editor básico (o "dia a dia")
- Entrada pelo botão "Editar" no FiMotion completo (e "Editar" no menu do vídeo aberto), que abre um projeto já com o vídeo atual.
- Biblioteca de mídia com arrastar e soltar (vídeo, áudio, imagem). Os formatos são os que o FFmpeg lê; AV1 e HDR também, se o decoder suportar, coisa que o Clipchamp não faz.
- Timeline multitrilha:
  - dividir (S), aparar pelas bordas, excluir, mover entre trilhas;
  - ímã ligável e desligável, zoom da timeline (Ctrl + roda, Ctrl 0);
  - seleção múltipla, copiar, colar, duplicar, agrupar;
  - remover vãos (um, ou "remover todos os vãos").
- Palco:
  - mover, escalar, girar, recortar e espelhar com alças;
  - ajustar (fit) ou preencher (fill);
  - proporções 16:9, 9:16, 1:1, 4:5, 4:3, 21:9 e personalizada;
  - fundo de cor ou desfoque (blur fill).
- Áudio: volume 0–200%, mudo, separar o áudio do vídeo, fade de entrada e saída.
- Velocidade de 0,1× a 16× (com preservação de tom no áudio).
- Texto simples: fonte, tamanho, cor e posição, sem animação (a animação vem na E2).
- Exportação:
  - 480p, 720p, 1080p e 4K, todas grátis;
  - fps original, 24, 25, 30 ou 60;
  - qualidade (CRF); sem modo "por tamanho final" (quem precisar comprime depois no Comprimir), mas a janela de exportação mostra **uma estimativa do tamanho do arquivo** (feita codificando trechos curtos do projeto, como o Comprimir faz) e a atualiza ao mudar resolução, formato ou qualidade;
  - MP4 (H.264/AAC), MKV ou MP4 com H.265;
  - só áudio (MP3/M4A);
  - **atalho:** se o projeto for só cortes de um único arquivo, exporta pelo motor do Dividir (sem recodificar o miolo), em segundos.
- Projeto: salvamento automático, recentes e "reapontar arquivo ausente".

### E2. Texto, transições e cor — feito
Notas da implementação: transição fica no clipe de entrada, centrada no corte, usando material além das bordas dos clipes (congela se não houver); efeitos e cor rodam no processador sobre a imagem de cada camada, antes da mesclagem; estimativa = trechos de 1 GOP (2 s) codificados com as opções escolhidas (projeto inteiro se curto). Pendências: o áudio não cruza nas transições; efeitos sem aceleração de GPU.
- Estimativa do tamanho final na janela de exportação (pedido do usuário, ver E1).
- Textos e títulos:
  - fontes do sistema e fontes próprias (TTF/OTF);
  - contorno, sombra e fundo;
  - animações de entrada e saída (surgir, deslizar, máquina de escrever, zoom);
  - terços inferiores prontos e créditos finais.
- Transições: dissolver, para preto, cortinas (wipe), deslizar, zoom, desfoque. Duração por arraste ou valor.
- Cor:
  - exposição, contraste, saturação, temperatura, matiz e vibração;
  - filtros prontos com intensidade;
  - **LUT .cube** (o Clipchamp não tem).
- Efeitos: desfoque, vinheta, preto e branco, sépia, VHS, glitch, brilho, zoom lento e rápido (Ken Burns), chroma key (verde, azul ou qualquer cor) com limiar e suavização.
- Formas e molduras simples; sobreposição de imagem (PiP) com cantos prontos; opacidade e modos de mesclagem (normal, tela, multiplicar, sobrepor).

### E3. Recursos que o Clipchamp não tem
- **Keyframes** de posição, escala, rotação, opacidade e volume, com curvas de suavização.
- **Reverso** e **congelar quadro**.
- **Ripple delete** e timeline magnética opcional.
- **Abaixar a música automaticamente sob a voz** (ducking) e **normalizar o volume** (LUFS).
- Marcadores na timeline e capítulos exportados no MP4/MKV.
- Exportar SRT e importar SRT para a trilha de legendas.

### E4. IA local (sem nuvem)
- **Legendas automáticas** na trilha de legendas com whisper (já temos), editáveis, com estilo (fonte, cor, contorno, posição).
- **Remover silêncios:** detectar pausas pelo nível de áudio (e pela transcrição), revisar uma a uma ou remover todas.
- **Editar pela transcrição:** apagar palavras do texto corta o vídeo. No Clipchamp isso só existe nas contas de trabalho.
- **Redução de ruído:** RNNoise, uma biblioteca pequena e local.
- Opcional e mais pesado:
  - texto para fala com Piper (local, vozes em português);
  - remoção de fundo de vídeo sem tela verde com um modelo de segmentação ONNX. Esse vira um módulo baixável, por causa do tamanho.

### E5. Desempenho e acabamento
- Compositor na GPU (wgpu, compartilhando o dispositivo do egui) para prévia 4K fluida.
- Exportação com encoder de hardware (NVENC, QSV, AMF), quando disponível, como opção "rápida".
- Visualizador de áudio, GIF (com limite de duração escolhível), vídeo vertical "para redes" com corte inteligente.

## 5. Interface (resumo)

```
┌ legenda: logo · nome do projeto · desfazer/refazer · Exportar ───────────────┐
│ Biblioteca │                 Palco (prévia)                │ Propriedades     │
│ (mídia,    │   alças no item selecionado; barra de play    │ do item: Ajustar, │
│ texto,     │                                               │ Cor, Efeitos,     │
│ transições)│                                               │ Velocidade, Áudio │
├────────────┴───────────────────────────────────────────────┴──────────────────┤
│ Timeline: régua · trilhas (vídeo/imagem/texto/áudio/legenda) · zoom · ímã     │
└───────────────────────────────────────────────────────────────────────────────┘
```

- O mesmo tema Material 3 e os mesmos componentes dos painéis Dividir e Comprimir.
- Atalhos compatíveis com o Clipchamp onde fizer sentido: S divide, Del exclui, Ctrl+Z/Y, Ctrl+C/V/D, Ctrl+G, Ctrl + / − / 0 para zoom. Assim quem vem dele já sabe usar.

## 6. Distribuição e licenças

- O editor vira um **módulo** (`fimotion-editor`), com o código do compositor dentro do núcleo. O FiMotion sem editor continua leve e rápido para abrir.
- Licenças:
  - **compatíveis com GPL-3.0:** FFmpeg (GPL, por causa do x264/x265, como hoje), RNNoise (BSD), Piper (MIT) e ONNX Runtime (MIT);
  - **verificar antes de incluir:** fontes extras (só OFL) e modelos de IA (licença de cada modelo).

## 7. Riscos e como mitigar

| Risco | Mitigação |
|---|---|
| Seek preciso lento em arquivos com GOP longo | Cache de quadros por clipe, decodificação à frente e proxies automáticos |
| Prévia e exportação ficarem diferentes | O mesmo compositor nos dois caminhos e testes de ouro por quadro |
| Escopo grande | Fases entregáveis: E1 sozinho já é útil e cobre o essencial do Clipchamp grátis |
| Sincronia de áudio com velocidade e reverso | O mixer trabalha no tempo do projeto; testes com batidas de referência |
| Desempenho em PCs fracos | Proxy, prévia em resolução reduzida e opção "pular quadros na prévia" |

## 8. Próximo passo sugerido

Começar pela **E0 + E1** como uma entrega só ("Editor básico"). Os critérios de aceite:
1. montar um vídeo com três clipes, um texto simples e uma música;
2. cortar, mudar a velocidade e aplicar fade;
3. exportar em 1080p, com a prévia fluida em 1080p num notebook comum.
