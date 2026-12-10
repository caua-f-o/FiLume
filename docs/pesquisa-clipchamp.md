# Inventário de recursos do Microsoft Clipchamp para vídeo (versões 2025-2026)

Pesquisa feita só em páginas públicas, sem login, sem criar conta e sem enviar nada. Data de referência: dezembro de 2026. Fontes principais: support.microsoft.com, clipchamp.com, Microsoft Tech Community, o roadmap do Microsoft 365 e algumas reviews.

Legenda de plano (conta pessoal): **[Grátis]**, **[Pago]** (Microsoft 365 Personal/Family ou Clipchamp Premium), **[?]** quando o plano não foi confirmado. Nas contas de trabalho/escola os planos se chamam Standard e Premium.

---

## 0. Contexto do produto

- **Plataformas:**
  - Editor no navegador (só Chrome e Edge ou outros Chromium; Firefox e Safari não funcionam; navegadores móveis também não). https://support.microsoft.com/en-US/Clipchamp/which-web-browsers-does-clipchamp-support
  - App para Windows, que usa a mesma tecnologia web.
  - O app iOS foi descontinuado em 9/jun/2026 (algumas páginas dizem 6/jun). https://support.microsoft.com/en-us/clipchamp/clipchamp-ios-app-deprecation
- **Onde roda o processamento:** na própria máquina (prévia e exportação são locais, não em servidor). Os arquivos de mídia não sobem para a nuvem, a não ser com o backup de conteúdo ligado. https://support.microsoft.com/en-us/topic/3cc49f81-ff39-4ec9-9853-fc69393b4425
- **Planos (conta pessoal):**
  - Grátis: exporta sem marca d'água até 1080p.
  - Pago: 4K, stock premium, filtros e efeitos premium, brand kit.
  - O Clipchamp não tem plano avulso. O Premium vem no Microsoft 365 Personal/Family (a review da TechRadar de 2026 aponta isso como ponto negativo).
  - https://clipchamp.com/pricing
  - https://support.microsoft.com/en-us/clipchamp/what-are-the-clipchamp-paid-plans-and-how-do-they-work
  - https://www.techradar.com/reviews/clipchamp-review
- **Tabela oficial de recursos (pessoal x trabalho):** https://support.microsoft.com/en-us/clipchamp/feature-comparison-between-clipchamp-for-work-and-personal-versions

---

## 1. Timeline e modelo de edição

| Recurso | Situação | Plano | Fonte |
|---|---|---|---|
| Timeline multitrilha (vídeo, áudio, texto e gráficos empilhados em camadas) | Sim. Camadas livres, sem trilhas fixas por tipo. Atalhos movem item para a trilha de cima ou de baixo (X + ↑/↓) | Grátis | https://support.microsoft.com/en-us/clipchamp/keyboard-shortcuts-for-clipchamp |
| Dividir (split) | Sim, tecla **S** | Grátis | idem |
| Aparar (trim) | Sim, arrastando bordas ou com Z/C + setas | Grátis | idem |
| Excluir | Sim (Del/Backspace) | Grátis | idem |
| Ripple delete / timeline magnética | **Não confirmado.** Ao excluir, fica um vão; existe uma ferramenta própria para fechar vãos | — | https://support.microsoft.com/en-us/clipchamp/how-to-remove-gaps-on-the-timeline |
| Remoção de vãos (gap removal) | Sim: "delete this gap", ícone de lixeira para vãos empilhados, botão direito > "Delete all visual gaps" | Grátis | idem |
| Snapping | Clipes encaixam na timeline e há snapping no palco (stage) para alinhar elementos (2023). **Botão para desligar: não confirmado** | Grátis | https://clipchamp.com/en/blog/new-exciting-clipchamp-updates/ |
| Zoom da timeline | Ctrl + = / Ctrl + − / Ctrl + 0 (ajustar à tela) | Grátis | atalhos |
| Desfazer/refazer | Ctrl+Z / Ctrl+Y | Grátis | atalhos |
| Atalhos de teclado | Cerca de 45 (gerais, exibição, navegação, mover, aparar); Ctrl + / abre a lista | Grátis | atalhos; https://clipchamp.com/en/blog/clipchamp-shortcuts |
| Seleção múltipla e edição de vários itens | Sim (Shift+clique, Ctrl+A). Permite aplicar efeito ou filtro a vários clipes de uma vez | Grátis | https://clipchamp.com/en/whats-new |
| Agrupar/desagrupar | Ctrl+G / Ctrl+Shift+G | Grátis | atalhos |
| Copiar, colar, duplicar | Ctrl+C / Ctrl+V / Ctrl+D | Grátis | atalhos |
| Timestamps e duração ao passar o mouse | Sim (2025) | Grátis | https://techcommunity.microsoft.com/t5/microsoft-365-insider-blog/microsoft-clipchamp-a-year-in-review-cohesive-ai-powered-video/ba-p/4474506 |
| Recolher barra lateral e timeline; modo claro/escuro; tela cheia na prévia | Sim (2025) | Grátis | idem |
| Velocidade | 0,1x a 16x, por slider ou valor digitado. Vale para vídeo e áudio e muda a duração do clipe | Grátis | https://support.microsoft.com/en-us/Clipchamp/how-to-speed-up-or-slow-down-a-video |
| Reverso (tocar de trás para frente) | **Não existe nativamente** segundo várias fontes de terceiros; não há opção "reverse" no painel de velocidade | — | https://moviemaker.minitool.com/news/clipchamp-reverse-video.html |
| Congelar quadro (freeze frame) | **Sem recurso nativo oficial.** O contorno é dividir e duplicar. Uma fonte de terceiros cita "Create freeze frame" no menu, mas é **não confirmado** | — | https://learn.microsoft.com/en-us/answers/a/11719880 |
| Recorte (crop) | Crop livre arrastando alças; dá para mudar a proporção do recorte. Vale para vídeo, imagem, sticker e GIF | Grátis | https://support.microsoft.com/en-US/Clipchamp/how-to-crop-videos-or-images-in-clipchamp |
| Rotação | Qualquer ângulo, até 360° | Grátis | https://clipchamp.com/en/whats-new |
| Espelhar (flip) | Horizontal e vertical | Grátis | https://support.microsoft.com/en-US/Clipchamp/how-to-flip-videos-vertically-or-horizontally |
| Fit/Fill | Sim, pelo botão na barra flutuante. É clipe a clipe; não dá para aplicar em todos de uma vez | Grátis | https://support.microsoft.com/en-us/clipchamp/how-to-change-the-aspect-ratio-of-a-video |
| Proporções de tela | 16:9 (padrão), 9:16, 1:1, 4:3, 4:5, 2:3 e 21:9. Proporção personalizada: **não confirmada** | Grátis | idem |
| Fundo do canvas | Barras pretas por padrão. Dá para pôr fundo de cor sólida ou degradê (seletor HSV ou HEX), fundo de vídeo ou imagem do stock, ou o efeito **Blur fill** | Grátis | https://clipchamp.com/en/whats-new ; https://clipchamp.com/en/blog/video-effects-to-enhance-video-editing/ |
| Duração de imagem na timeline | Ajustável | Grátis | hub de suporte |
| Versões e cópias de projeto | Há um artigo "Can I save different versions…" no hub; detalhes não verificados | ? | https://support.microsoft.com/en-us/clipchamp/clipchamp-support |

---

## 2. Importação e captura de mídia

- **Vídeo aceito:** MP4, MOV, WEBM, AVI, DIVX, 3GP, WMV, VOB, MKV (algumas versões da página citam também FLV). Alguns formatos passam por conversão automática, o que deixa a importação mais lenta.
  - Versões regionais e antigas da página dizem que **AV1 e HDR não são suportados**.
  - Nada sobre ProRes.
  - https://support.microsoft.com/en-us/Clipchamp/video-file-formats-supported-by-clipchamp
- **Áudio aceito:** MP3, WAV, M4A, OGG, OPUS, FLAC.
- **Imagem aceita:** JPG, PNG, TIFF, BMP, GIF, SVG, WEBP.
- **Tamanho de arquivo:** não há limite oficial, mas arquivos grandes deixam o editor lento. Para 4K, a recomendação é comprimir para 1080p se não for exportar em 4K. **[Grátis]**
  - https://support.microsoft.com/clipchamp/are-there-input-file-size-limits-on-clipchamp
  - https://support.microsoft.com/en-us/clipchamp/4k-video-support-in-clipchamp
- **Origens (conta pessoal):** computador, OneDrive, Google Drive, Dropbox (pela aba "Your media"), integração com Xbox e celular. A tabela de comparação marca Xbox/Google Drive/Dropbox como "não", o que **conflita** com as páginas de ajuda.
- **Gravação de tela:** modos "screen" e "screen & camera" no web e no app. Detalhes **[Grátis]**:
  - O áudio do sistema só é capturado ao gravar uma aba do navegador.
  - Cada gravação vira um arquivo WebM. Gravando tela + câmera, saem 2 arquivos agrupados na timeline.
  - Limite de **30 minutos por gravação**.
  - https://support.microsoft.com/en-us/clipchamp/how-to-make-a-screen-recording
  - https://support.microsoft.com/en-us/clipchamp/is-there-a-maximum-project-length
- **Webcam:** a nova experiência de câmera (desde 1/dez/2025, no lugar do Speaker Coach) traz:
  - desfoque de fundo e fundos de imagem ou vídeo;
  - **teleprompter**;
  - pausar/retomar, refazer tomada e contador de tempo.
  - **[Grátis]** pela tabela ("live webcam backgrounds" disponível em todos os planos).
  - https://support.microsoft.com/en-US/Clipchamp/speaker-coach-deprecation-what-you-need-to-know
- **Gravação de voz (voice recorder):** sim. **[Grátis]**
- **Biblioteca de stock:** vídeos, imagens, músicas e efeitos sonoros, fundos, formas vetoriais, molduras, stickers (inclui adesivos em ASL), anotações. GIFs e stickers via **GIPHY** (só conta pessoal). **[Grátis]** para a seleção básica, **[Pago]** para a premium. A TechRadar diz que boa parte da música é premium.
  - https://support.microsoft.com/en-us/Clipchamp/how-to-add-gifs-to-videos
- **Brand kit:** ver seção 7. **[Pago]** na conta pessoal.
- **Backup de conteúdo na nuvem (OneDrive):** as fontes oficiais **divergem**.
  - O artigo "Using Content Backup" diz que é Premium.
  - A página de preços e a tabela de comparação dizem que está incluído no Grátis.
  - É ativado por projeto. Sem ele, o projeto guarda só metadados, e pode ser preciso reapontar ("relink") os arquivos depois.
  - https://support.microsoft.com/en-us/clipchamp/using-content-backup
  - https://clipchamp.com/pricing

---

## 3. Visual

- **Filtros:** aba Filtros com controle de intensidade; um filtro por vez em cada clipe. **[Grátis]** para os básicos, **[Pago]** para os premium.
  - Os nomes dos filtros não estão listados na página oficial (**não confirmado**).
  - https://support.microsoft.com/en-us/clipchamp/how-to-add-filters-to-a-video
- **Ajuste de cor (aba "Adjust colors"):** exposição, contraste, saturação, temperatura e transparência, com botão de reset. Brilho se ajusta via exposição. Não há confirmação de controles avançados (curvas, rodas de cor, LUT, HSL). **[Grátis]**
  - https://support.microsoft.com/en-us/Clipchamp/how-to-change-the-color-of-a-video
- **Efeitos (aba própria, separada dos filtros):** dá para combinar filtro e efeito no mesmo clipe. Efeitos com ajuste mostram um ícone de configurações (intensidade, velocidade etc.). Nenhum efeito aparece marcado como premium.
  - Lista citada: green screen, flash, pulse, spin, rotate, VHS, vaporwave, aberração cromática, crash zoom, slow zoom, remoção de preto/branco, blur, blur fill, filmic, glow, glitch, disco, color shift, glass, comic, retro graphics, vertical, radial, smoke, kaleidoscope.
  - https://clipchamp.com/en/blog/video-effects-to-enhance-video-editing/
  - https://support.microsoft.com/en-us/clipchamp/how-to-add-special-effects-to-videos
- **Transições:** padrão cross fade. Arrasta-se entre dois clipes encostados (não funciona se houver vão). Duração por slider ou valor numérico. **[Grátis]** para uma boa parte; existem opções pagas.
  - Tipos citados: fade, fade to black, cross-dissolve, wipes, blinds, pixelate, 3D page turn, pan, zoom, swipe, spin, glitch, jump cut, desfoque, além de categorias cartoon e 3D.
  - https://support.microsoft.com/en-us/clipchamp/how-to-add-transitions-and-fades-to-videos
  - https://clipchamp.com/en/blog/add-transitions-videos-slideshows/
- **Fade in/out por clipe:** vale para vídeo, imagem e áudio. Até 2 s pelo slider, mais digitando, com teto de 50% da duração do clipe. **[Grátis]**
- **Chroma key:** efeito green screen para fundo verde, azul ou vermelho, com ajuste de limiar (threshold). **[Grátis]**
  - https://support.microsoft.com/en-us/Clipchamp/how-to-use-the-green-screen-effect-in-clipchamp
- **Remoção de fundo por IA:** só em **imagens**. Não remove fundo de vídeo comum (para vídeo, a saída é o chroma key ou o fundo da webcam na gravação).
  - Plano: a tabela diz **[Grátis]**, mas um post antigo do blog dizia que viraria pago depois do preview, então há **conflito**.
  - https://support.microsoft.com/en-us/Clipchamp/how-to-remove-background-from-your-photos-and-images
- **Picture-in-picture:** posições predefinidas nos cantos ou redimensionamento livre. **[Grátis]**
  - https://support.microsoft.com/en-us/Clipchamp/how-to-use-picture-in-picture
- **Sobreposições, formas e molduras:** formas vetoriais (básicas, orgânicas, desenhadas à mão) com cor, tamanho e orientação editáveis, além de molduras e stickers. **Máscaras de recorte:** não confirmado.
- **Modos de mesclagem:** sim, no painel de propriedades. O modo "Screen" está documentado; a lista completa não foi confirmada.
  - https://clipchamp.com/fi/blog/how-to-create-double-exposure-video-effect/
- **Opacidade:** slider de transparência. **[Grátis]**
- **Keyframes:** **não existem** para propriedades arbitrárias (posição, escala, opacidade). Há um pedido aberto no feedback portal.
  - Item de roadmap RM564968: animações predefinidas de entrada e saída para **texto**, com duração e direção. Aparece como "Launched", GA em julho de 2026.
  - https://mc.merill.net/message/RM564968
  - https://learn.microsoft.com/en-us/answers/questions/5522382/add-custom-image-animation-feature-to-clipchamp
- **Ken Burns e zoom:** só pelos efeitos predefinidos "slow zoom" e "crash zoom" (rápido ou gradual, para dentro ou para fora). Não há controle de caminho.
- **Estabilização:** **não confirmada.** Uma fonte neutra de 2024 diz que não existe; uma página de concorrente afirma que existe, sem confirmação oficial.
- **Upscaler de vídeo por IA (Video Super Resolution):** só no app Windows, processado localmente (CPU ou NPU de PCs Copilot+). Alvos: 480p, 720p, 1080p e 4K. Saiu em set/2026. Plano: **[?]**
  - https://support.microsoft.com/clipchamp/how-to-upscale-videos-with-video-super-resolution
- **Conta-gotas (color picker) que pega cor da mídia:** sim (2025).

---

## 4. Texto, títulos e legendas

- **Títulos e textos:** aba Text com estilos, títulos animados (por exemplo typewriter, glitch, bounce), texto em duas linhas e overlays de legenda. Fade de entrada e saída via aba "Animate". Sem limite de quantidade de textos.
  - Títulos animados ("motion titles"): **[Grátis]** na conta pessoal; não existem nos planos de trabalho.
  - https://support.microsoft.com/en-US/Clipchamp/how-to-add-text-and-titles-to-a-video
- **Terços inferiores (lower thirds):** aparecem no marketing e nos templates. Um passo a passo dedicado **não foi confirmado**.
- **Fontes:** biblioteca própria (mais de 20 adicionadas em 2025, como Montserrat e Playball). Upload de fonte própria (TTF, OTF, WOFF) só pelo brand kit **[Pago]**.
- **Legendas automáticas:**
  - Uma língua por vídeo; filtro de palavrões opcional; reconhecimento sem intervenção humana.
  - Transcrição editável. Na versão de trabalho, apagar texto da transcrição corta o vídeo.
  - Estilo: fonte, cor, posição predefinida, negrito, itálico, sublinhado, entrelinha, espaçamento, contorno e sombra.
  - **Download em .SRT:** sim. Importar SRT: **não documentado**.
  - Legendas ligadas saem gravadas no vídeo exportado.
  - **[Grátis]**
  - https://support.microsoft.com/en-us/clipchamp/how-to-use-autocaptions-in-clipchamp
- **Idiomas das legendas:** um post de 2023 fala em "140 idiomas". A página oficial remete a uma lista no Microsoft Learn. Português **não foi verificado na lista**, embora seja provável.
- **Créditos finais (end credits):** sim, há artigo próprio.

---

## 5. Áudio

| Recurso | Situação | Plano | Fonte |
|---|---|---|---|
| Volume | 0 a 200% | Grátis | https://support.microsoft.com/en-us/Clipchamp/how-to-change-the-volume-of-a-video-or-audio-clip |
| Mudo e separar áudio do vídeo (detach) | Sim | Grátis | https://support.microsoft.com/clipchamp/how-to-mute-separate-and-delete-audio-from-video |
| Fade in/out | Sim | Grátis | transições/fades |
| Supressão de ruído por IA | Sim (ruído, eco, estática). No vídeo, é preciso separar o áudio antes | Grátis | https://support.microsoft.com/en-us/clipchamp/how-to-use-noise-suppression |
| Remoção de silêncio ("auto cut") | Remove pausas acima de 3 s e deixa uma pequena pausa natural; revisão item a item ou "remove all" | Grátis | https://support.microsoft.com/en-us/Clipchamp/how-to-use-silence-removal |
| Visualizador de áudio | Overlay com tamanho, posição e cores editáveis | Grátis | https://clipchamp.com/en/features/audio-visualiser/ |
| Texto para fala (Azure AI Speech) | Várias vozes por idioma; tom em 5 níveis; velocidade cerca de 0,5x a 2x; limite de caracteres varia por idioma. Idiomas: "80+" no marketing, "170 idiomas / 400 vozes" no post de 2023 (**conflito**) | Grátis | https://support.microsoft.com/en-us/clipchamp/how-to-use-the-text-to-speech-feature |
| Biblioteca de músicas e efeitos sonoros | Royalty-free; muitas faixas são premium | Grátis/Pago | pricing; TechRadar |
| Velocidade do áudio | Sim, pelo seletor de velocidade | Grátis | whats-new |
| Keyframes de volume / ducking automático | **Não confirmado** (não documentado) | — | — |
| Normalização de volume | **Não confirmado** | — | — |
| Sincronizar com a batida (beat sync) | **Não confirmado** | — | — |

---

## 6. Recursos de IA (até dez/2026)

- **Auto compose:** monta um vídeo curto a partir da sua própria mídia, com estilos escolhidos por polegar para cima ou para baixo. Exporta em 1080p. Só conta pessoal. **[Grátis]**
  - https://support.microsoft.com/en-us/Clipchamp/how-to-use-video-auto-composition
- **Já citados nas seções anteriores** (todos **[Grátis]**, exceto o upscaler, cujo plano não foi confirmado):
  - legendas automáticas e transcrição;
  - remoção de silêncio;
  - supressão de ruído;
  - texto para fala;
  - remoção de fundo de imagem;
  - upscaler (só no app Windows).
- **Editar vídeo editando a transcrição:** só nas contas de trabalho.
- **Copilot (contas de trabalho):** "Create a video" na Clipchamp Home.
  - O Copilot escreve o roteiro, gera a narração e monta o vídeo com stock. Aceita um arquivo PowerPoint como base.
  - **Não gera** imagens ou vídeos novos.
  - Exige Microsoft 365 com Copilot Chat e o Clipchamp liberado pelo admin.
  - https://support.microsoft.com/en-us/clipchamp/how-to-create-video-with-copilot
- **Copilot no video hub:** resume vídeos e responde perguntas a partir da transcrição.
- **Sora 2:** anunciado no Ignite 2025 dentro do Microsoft 365 Copilot (Frontier), mas **não confirmado** dentro do editor Clipchamp.
- **Speaker Coach:** removido em 1/12/2025.
- **Geração de vídeo ou imagem por prompt no editor pessoal:** não existe (a TechRadar lista isso como ponto negativo).

---

## 7. Templates, brand kit, intro e outro

- **Templates:** mais de 100 (intros de YouTube, explicativos, vendas, datas comemorativas).
  - Galeria de templates: conta pessoal.
  - Criar e compartilhar templates próprios: só trabalho.
  - **[Grátis]**, com alguns itens premium.
- **Brand kit:** logos (PNG, JPG, SVG), paletas por HEX e fontes personalizadas.
  - **[Pago]** na conta pessoal (uma marca).
  - Nas contas de trabalho vem incluído e pode ser distribuído para a organização inteira.
  - https://support.microsoft.com/en-us/clipchamp/how-to-use-the-brand-kit-tool-in-clipchamp
- **Intros e outros:** via templates e títulos; não há assistente dedicado.

---

## 8. Exportação

- **Resoluções:** 480p, 720p e 1080p **[Grátis]**; 4K **[Pago]**.
  - https://support.microsoft.com/en-us/clipchamp/how-to-choose-the-right-export-resolution
- **Formato de vídeo:** **só MP4, fixo em 30 fps.**
  - Nada documentado sobre escolher fps, bitrate, codec ou nível de compressão.
  - Gravações de reunião do Teams seguem as configurações do Teams.
  - https://support.microsoft.com/en-us/Clipchamp/what-format-is-my-video-exported-in
- **GIF:** até 15 s, sem áudio. **[Grátis]**
- **Só áudio:**
  - O "What's new" e a página de preços falam em MP3 grátis e ilimitado.
  - A página de formato fala em M4A (**conflito**).
  - A página de exportação diz que só está disponível para projetos que contêm apenas áudio.
- **Destinos (conta pessoal):** download local, OneDrive, Google Drive, YouTube, TikTok, Dropbox, LinkedIn (páginas de empresa).
- **Destinos (contas de trabalho):** OneDrive/SharePoint, player do Microsoft 365, link de compartilhamento.
- **Marca d'água:** nunca é aplicada. Recursos premium (marcados com um losango) simplesmente bloqueiam a exportação até você remover o recurso ou assinar.
  - https://support.microsoft.com/en-us/Clipchamp/does-clipchamp-add-a-watermark-to-videos
- **Duração:** sem limite imposto, mas a recomendação é até cerca de 10 min. Projetos longos podem falhar conforme a máquina.
- **Tamanho do arquivo:** exportações costumam sair maiores que o original (há artigo de suporte sobre isso).

---

## 9. Limitações e desempenho

- Renderização e prévia **locais** (navegador ou app que usa tecnologia web): o desempenho depende de CPU, GPU, RAM e disco. A Microsoft recomenda vídeos de até ~10 min. https://support.microsoft.com/en-us/clipchamp/is-there-a-maximum-project-length
- Só Chrome e Edge; sem Firefox ou Safari; sem editor móvel (app iOS encerrado, nunca houve app Android).
- Mídia 4K importa devagar e pode travar a edição.
- AV1 e HDR não suportados (segundo versões regionais e antigas da página de formatos; a versão atual em inglês não menciona).
- Sem backup de conteúdo, limpar o cache pode exigir reapontar os arquivos.
- Gravação limitada a 30 min por take; áudio do sistema só ao gravar uma aba.
- O upscaler é só do app Windows.

---

## Lacunas e pontos fracos do Clipchamp

1. **Sem keyframes** de posição, escala, opacidade ou volume. Só animações predefinidas (texto em 2026).
2. **Sem reverso, sem freeze frame nativo, sem estabilização confirmada.**
3. **Exportação engessada:** só MP4 a 30 fps, sem bitrate, fps ou codec; arquivos grandes.
4. **Correção de cor básica:** sem curvas, rodas, LUT ou scopes.
5. **Remoção de fundo por IA só em imagens**, não em vídeo.
6. **Sem ripple delete nem timeline magnética documentados:** vãos precisam ser removidos à parte.
7. **Áudio limitado:** sem keyframes de volume, ducking, normalização ou beat sync documentados.
8. **Desempenho:** lentidão com vídeos longos ou 4K e arquivos grandes (Filmora, Capterra, G2).
9. **Plano pago:** sem plano avulso, só via Microsoft 365; boa parte do stock e da música é premium.
10. **Dependência do ambiente web e online** (crítica de usuários no G2); só Chrome e Edge.
11. **Diferenças entre conta pessoal e de trabalho:**
    - Só na pessoal: GIPHY, auto compose, títulos animados.
    - Só na de trabalho: editar pela transcrição, Copilot.
12. **Documentação inconsistente** (backup de conteúdo, formato do áudio exportado, número de idiomas do TTS).

Fontes das críticas:
- https://www.techradar.com/reviews/clipchamp-review
- https://www.capterra.com/p/202357/Clipchamp/reviews/
- https://www.g2.com/products/clipchamp
- https://filmora.wondershare.com/video-editor-review/clipchamp-video-editor.html

---

## Checklist compacto

| Categoria | Recurso | Tem? | Plano |
|---|---|---|---|
| Timeline | Multitrilha, split, trim, delete | ✔ | Grátis |
| | Ripple delete / magnética | ✘ / não confirmado | — |
| | Remoção de vãos | ✔ | Grátis |
| | Zoom, undo/redo, atalhos (~45) | ✔ | Grátis |
| | Multi-select, agrupar, copiar, colar, duplicar | ✔ | Grátis |
| | Velocidade 0,1x a 16x | ✔ | Grátis |
| | Reverso | ✘ | — |
| | Freeze frame | ✘ (contorno manual) | — |
| | Crop, rotação livre, flip, fit/fill | ✔ | Grátis |
| | Proporções 16:9, 9:16, 1:1, 4:3, 4:5, 2:3, 21:9 | ✔ | Grátis |
| | Fundo de cor ou degradê, blur fill | ✔ | Grátis |
| Importação | Vídeo, áudio e imagem em vários formatos (AV1 e HDR não) | ✔ | Grátis |
| | Tela, webcam, tela+câmera, voz (30 min) | ✔ | Grátis |
| | Teleprompter e fundo de webcam | ✔ | Grátis |
| | Stock: vídeo, imagem, música, GIF (GIPHY), stickers, formas | ✔ | Grátis/Pago |
| | Backup no OneDrive | ✔ | conflito Grátis/Pago |
| Visual | Filtros (com intensidade) | ✔ | Grátis/Pago |
| | Ajuste de cor (exposição, contraste, saturação, temperatura) | ✔ | Grátis |
| | Efeitos (25+) | ✔ | Grátis |
| | Transições | ✔ | Grátis/Pago |
| | Chroma key | ✔ | Grátis |
| | Remoção de fundo (imagem) | ✔ | Grátis (conflito) |
| | Remoção de fundo (vídeo) | ✘ | — |
| | PiP, opacidade, modos de mesclagem | ✔ | Grátis |
| | Keyframes | ✘ | — |
| | Ken Burns (só via efeito zoom) | parcial | Grátis |
| | Estabilização | não confirmado | — |
| | Upscaler IA (só Windows) | ✔ | ? |
| Texto | Títulos animados | ✔ | Grátis |
| | Fontes próprias | ✔ | Pago (brand kit) |
| | Legendas automáticas, edição, estilo | ✔ | Grátis |
| | Exportar SRT | ✔ | Grátis |
| | Importar SRT | não confirmado | — |
| Áudio | Volume até 200%, mudo, detach, fade | ✔ | Grátis |
| | Supressão de ruído, remoção de silêncio | ✔ | Grátis |
| | Visualizador de áudio | ✔ | Grátis |
| | TTS (vozes, tom, velocidade) | ✔ | Grátis |
| | Normalização, ducking, beat sync | não confirmado | — |
| IA | Auto compose (pessoal) | ✔ | Grátis |
| | Copilot (só trabalho) | ✔ | licença |
| | Editar pela transcrição (só trabalho) | ✔ | licença |
| | Speaker Coach | ✘ (removido 12/2025) | — |
| Marca | Templates | ✔ | Grátis |
| | Brand kit | ✔ | Pago |
| Exportação | 480p, 720p, 1080p | ✔ | Grátis |
| | 4K | ✔ | Pago |
| | Formato | só MP4 a 30 fps | — |
| | GIF ≤15 s | ✔ | Grátis |
| | Só áudio (MP3/M4A, conflito) | ✔ | Grátis |
| | YouTube, TikTok, OneDrive, Google Drive, Dropbox, LinkedIn | ✔ | Grátis |
| | Marca d'água | nunca | — |