# Estudo: OpenCut e o FiMotion

Feito em dez/2026, lendo o código-fonte dos dois repositórios do OpenCut (só leitura, nada foi copiado para o FiLume):
- `github.com/OpenCut-app/OpenCut`: reescrita, commit e668010;
- `github.com/OpenCut-app/opencut-classic`: o editor completo, commit cf5e79e.

O objetivo é que as próximas fases do FiMotion conversem com o que o OpenCut já resolveu. As referências gerais de produto são o **CapCut** (fluxo rápido, biblioteca de recursos, timeline magnética) e o **Premiere** (precisão, ferramentas de corte, controle de efeitos e keyframes).

Licença: os dois repositórios são MIT, que é compatível com a GPL-3.0 do FiLume. Se algum trecho for portado no futuro, é preciso manter o aviso de copyright MIT no arquivo e citá-lo no LEIA-ME. Até agora o aproveitamento é só de ideias e estruturas.

## 1. O que é o OpenCut hoje

| Repositório | Situação | O que interessa |
|---|---|---|
| **OpenCut** (novo) | Reescrita começando do zero: núcleo em Rust, app desktop em GPUI. Planeja plugins, "Editor API", servidor MCP, modo headless e aba de scripts. Hoje o desktop é só um esqueleto com 4 painéis vazios (cerca de 1.200 linhas). | A **direção**: núcleo em Rust com a UI como casca fina, e os mesmos 4 painéis que já temos (biblioteca, prévia, inspetor, timeline). |
| **opencut-classic** | Editor web completo (Next.js) com cerca de 82 mil linhas. A lógica está migrando para crates Rust (wgpu/WGSL compilados para wasm). | Quase tudo: modelo da timeline, keyframes, comandos, snapping, ripple, máscaras, efeitos, renderizador, transcrição. |

Em resumo, o "OpenCut de verdade" para estudo é o classic. O novo mostra para onde ele vai, e é para o mesmo lugar onde o FiMotion já está: nativo, com núcleo em Rust/C++.

## 2. Arquitetura lado a lado

| Camada | opencut-classic | FiMotion hoje |
|---|---|---|
| UI | React, painéis redimensionáveis (assets · preview · properties / timeline) | egui, os mesmos 4 painéis (`editor/library.rs`, `stage.rs`, `inspector.rs`, `timeline.rs`) |
| Estado | `EditorCore` singleton com *managers*: timeline, scenes, playback, selection, clipboard, media, project, save, audio, renderer | `Editor` (struct única em `editor/mod.rs`) + `Project` (`vedit/project.rs`) |
| Edição | Classe `Command` (execute/undo/redo) + `BatchCommand`. A maioria dos comandos guarda um *snapshot* das trilhas antes de agir. | `History` com snapshots do projeto inteiro; as operações são métodos de `Project` (`split`, `trim_*`, `move_items`, `close_gap`, ...). |
| Tempo | `MediaTime` = inteiro em **ticks de 1/120.000 s** (Rust `crates/time`), além de `FrameRate` e timecode | inteiro em **microssegundos** (`SEC = 1_000_000`), com fps em fração no `Canvas` |
| Render | O TS monta uma árvore de nós (video/image/text/graphic/sticker/effect-layer). Um `FrameDescriptor` (lista de quads + texturas + máscaras) vai para o compositor Rust/wgpu, que roda os passes WGSL. Há um *fallback* em Canvas 2D. | O compositor Rust na CPU (`vedit/compose.rs`, `fx.rs`, `text.rs`) com decodificação FFmpeg em C++ (`core/src/vedit.cpp`). Prévia e exportação passam pelo mesmo caminho. |
| Áudio | Web Audio + soundtouch (preservar tom), forma de onda | `vedit/mix.rs`, `playback.rs` |
| Persistência | IndexedDB/OPFS com **31 migrações de esquema** (`services/storage/migrations/v0-to-v1 … v30-to-v31`), cada uma com teste | `.fimotion` JSON com campo `version` |
| Exportação | WebCodecs/mediabunny: MP4/WebM, qualidade baixa/média/alta | FFmpeg: H.264/H.265, CRF, fps, resolução, estimativa de tamanho, atalho sem recodificar |

**Conclusões**
1. A forma geral já é a mesma. Não há motivo para reescrever, e sim para **evoluir o modelo** nos pontos em que o OpenCut é mais maduro (keyframes, registros, ações).
2. O snapshot como desfazer é o que o próprio OpenCut faz na prática, então pode ficar. Vale só agrupar as mudanças contínuas (arrastar um valor) numa entrada única, como o `preview-tracker.ts` deles faz.
3. As 31 migrações mostram que o formato muda muito. O `.fimotion` precisa ganhar **migrações explícitas por versão, com teste**, antes das mudanças grandes deste plano.
4. **Ticks e microssegundos.** 120.000 ticks/s representa exatamente um quadro em 23,976, 29,97, 59,94, 24, 25, 30, 50 e 60 fps. Em microssegundos, um quadro a 29,97 fps (33.366,67 µs) não é exato. Hoje contornamos isso arredondando para o quadro (`frame_at`/`frame_time`). Como isso funciona, a decisão é **manter µs** e só exigir que as edições caiam em quadros. A troca para ticks fica registrada como opção, pois viria numa migração do formato.

## 3. Modelo de dados: mapeamento

| Conceito OpenCut | Equivalente no FiMotion | Ação |
|---|---|---|
| `TProject{metadata, scenes[], settings{fps, canvasSize, background}}` | `Project{name, canvas, assets, tracks}` | Ganhar `scenes` mais tarde (ver "Sequências" na fase F6) |
| `SceneTracks{overlay[], main, audio[]}`: **trilha principal fixa** (a "main track" do CapCut), sobreposições acima, áudio abaixo | `tracks: Vec<Track>` com `main_track()` deduzida | Tornar a trilha principal explícita, com sobreposições acima e áudio abaixo, como no CapCut |
| Tipos de trilha: video/text/audio/graphic/effect | trilhas genéricas | Manter genéricas (como o Premiere), mas com **capacidades** por trilha (`track-capabilities.ts`): o que aceita, se pode silenciar ou esconder |
| Elemento `{startTime, duration, trimStart, trimEnd, sourceDuration}` | `Item{start, kind: Media{src_in, src_out}}` | Equivalentes. O nosso já guarda in/out na fonte. |
| `retime{rate, maintainPitch}` | `speed` | Acrescentar `keep_pitch` (hoje está implícito) |
| `animations.channels[path]` com chaves `{time, value, segmentToNext: step/linear/bezier, tangentMode, handles}` | `anim_in`/`anim_out` (predefinidas) | **Adotar canais de keyframes por caminho de propriedade** (fase F3) |
| `effects[]` (definição + `params`) e `EffectElement` numa trilha de efeitos (camada de ajuste) | `effects: Vec<Effect>`, `color`, `filter`, `lut`, `chroma` | Criar o item **camada de ajuste** (o Premiere chama de *Adjustment Layer*; o CapCut, de "Ajuste") |
| `masks[]`: definições prontas (retângulo, elipse, estrela, coração, diamante, faixas de cinema, divisão, texto) e máscara livre (caminho bezier), com *feather* em SDF | — | Fase F4 |
| `bookmarks{time, note, color, duration}` | — | Marcadores (fase F2) |
| `params` + registro de parâmetros (`params/`) e registro do painel de propriedades | campos fixos no `Item` e UI escrita à mão no inspetor | **Registro de propriedades** (fase F1). É a base para keyframes, alternar keyframe e desfazer de arraste. |
| Gráficos (retângulo, elipse, polígono, estrela, com traço) | `Shape` (`ShapeKind`) | Já temos |
| Texto com fundo (padding, raio, deslocamento), tipografia | `TextStyle` (contorno, sombra, fundo) | Acrescentar padding/raio no fundo e espaçamento de letras e linhas |
| Blend modes (17, padrão W3C) | `Blend` (4: normal, tela, multiplicar, sobrepor) | Completar a lista |

## 4. Funcionalidades: OpenCut × CapCut × Premiere × FiMotion

Legenda: ✅ tem · ◐ parcial · — não tem.

| Recurso | OpenCut classic | CapCut | Premiere | FiMotion hoje |
|---|---|---|---|---|
| Timeline multitrilha, dividir, aparar, mover | ✅ | ✅ | ✅ | ✅ |
| Trilha principal magnética | ✅ (main track começa em 0) | ✅ | — (usa ripple) | ◐ (ímã de encaixe) |
| Snapping em bordas, agulha, marcadores, keyframes | ✅ (limiar de 10 px convertido pelo zoom) | ✅ | ✅ | ◐ (bordas e agulha) |
| Edição ripple ligável | ✅ | ✅ | ✅ | ◐ (fechar vãos) |
| Dividir e apagar esquerda/direita (Q/W) | ✅ | ✅ | ✅ | — |
| Ferramentas roll/slip/slide, J/K/L, marcar entrada e saída (I/O) | — | — | ✅ | — |
| Mover e redimensionar em grupo | ✅ | ✅ | ✅ | ✅ (mover) |
| Separar e recuperar áudio da fonte | ✅ | ✅ | ✅ (desvincular) | ◐ (só separar) |
| Marcadores com nota, cor e duração | ✅ | — | ✅ | — |
| Keyframes por propriedade com bezier e editor de curvas | ✅ | ✅ (com curvas prontas) | ✅ | — |
| Máscaras (formas, livre, *feather*) | ✅ | ✅ | ✅ | — |
| Efeitos na GPU | ✅ (só desfoque implementado) | ✅ (centenas) | ✅ | ◐ (10 efeitos e 4 modos de mesclagem, na CPU) |
| Transições | — ("em breve") | ✅ | ✅ | ✅ |
| Cor, LUT, chroma key | — | ✅ | ✅ (Lumetri) | ✅ |
| Camada de ajuste | ✅ (trilha de efeitos) | ✅ | ✅ | — |
| Legendas automáticas (whisper local) | ✅ (ONNX no navegador) | ✅ (nuvem) | ✅ | ◐ (no FiPlay, ainda não no editor) |
| Importar e exportar SRT/ASS | ✅ | ✅ | ✅ | — |
| Cenas e sequências aninhadas | ✅ (cenas) | ◐ (composto) | ✅ (aninhar) | — |
| Velocidade constante com tom preservado | ✅ | ✅ (com curvas) | ✅ | ✅ |
| Guias de layout (TikTok/Reels) | ✅ | ✅ | ◐ | — |
| Stickers | ✅ (online) | ✅ | — | — (fora do escopo: exige serviço online) |
| Exportação H.265, CRF, estimativa, sem recodificar | — | ◐ | ✅ | ✅ |
| Desempenho com 4K e arquivos longos | ◐ (navegador) | ✅ | ✅ | ◐ (CPU) |

O FiMotion já **passa o OpenCut** em transições, cor/LUT/chroma, exportação e no caminho nativo. O OpenCut está à frente em **estrutura de edição**: keyframes, máscaras, registros, ações, marcadores, ripple, cenas e transcrição dentro do editor.

## 5. O que adotar (padrões concretos)

1. **Registro de ações** (`actions/definitions.ts`). Uma tabela única `ação → {descrição, categoria, atalhos padrão}`, invocada por teclado, menu, barra e menu de contexto. Os atalhos são editáveis e migram entre versões. No FiMotion, isso substitui o `if k(Key::...)` espalhado em `mod.rs`, gera a janela "Atalhos de teclado" e permite um perfil de atalhos "Premiere".
2. **Registro de propriedades animáveis**. Cada propriedade (`transform.x`, `opacity`, `volume`, `effects.<id>.amount`, ...) declara tipo, faixa, valor padrão e interpolação, com `get`/`set` sobre o `Item`. O inspetor desenha a partir desse registro, e o botão ◆ de keyframe aparece sozinho em tudo que é animável.
3. **Canais de keyframes** como no OpenCut. Tempo relativo ao início do item; segmento `step | linear | bezier`, com alças e modo de tangente (`auto`, `aligned`, `broken`, `flat`); extrapolação "hold". O compositor resolve o valor no tempo t (`resolve_number_at`). Ao **dividir** um item, os canais são divididos com um keyframe na fronteira (`splitAnimationsAtTime`), e ao aparar eles são preservados.
4. **Divisão com invariante de fonte** (`split-elements.ts`). Calcular o ponto de corte na fonte uma vez só e derivar a outra metade dele, para não perder um tique com velocidade diferente de 1×. Vale para o nosso `Project::split` com `speed`.
5. **Snapping por fontes**. Cada fonte entrega pontos (bordas de itens, agulha, marcadores, keyframes) e o limiar é fixo em **pixels** (10 px), convertido em tempo pelo zoom. Mostrar uma linha indicadora (já temos `snap_line`).
6. **Ripple como diff** (`ripple/diff.ts` + `apply.ts`). Compara as trilhas antes e depois de uma operação e desloca o que vem depois. Com isso o ripple vira um **modo ligável** que vale para excluir, aparar e mover, e não uma função à parte.
7. **Posicionamento** (`timeline/placement`). Ao soltar ou mover, resolve se o destino é uma trilha existente ou uma nova (acima ou abaixo) e se o item é compatível com a trilha, e evita sobreposição. A trilha principal começa sempre em 0.
8. **Definições de efeito como dados**: `{tipo, nome, palavras-chave, params, passes}`. O compositor executa passes. No FiMotion os efeitos continuam em Rust, mas com a mesma forma (definição + params). Isso deixa a GPU (fase F5) como troca de *backend*, e não reescrita.
9. **Máscaras** com SDF e *feather*: as formas prontas e a máscara livre, com inverter, expandir e suavizar.
10. **Migrações do formato** com teste por versão.
11. **Pré-visualização de valor sem poluir o desfazer** (`preview-tracker.ts`): enquanto arrasta, aplica sem gravar e, ao soltar, grava uma entrada só.

Não adotar:
- stickers e sons online (exigem serviço externo e licenças);
- a arquitetura web (React/IndexedDB) e o *fallback* em Canvas;
- o "projeto dentro do navegador": o nosso é arquivo `.fimotion`.

## 6. O que tirar do CapCut e do Premiere

**CapCut: fluxo e descoberta**
- Barra de categorias à esquerda com ícones: Mídia · Áudio · Texto · Formas · Efeitos · Transições · Filtros · Ajustes · Legendas. O OpenCut usa a mesma ideia (`TAB_KEYS`). Hoje temos 4 abas em dois segmentados.
- Trilha principal magnética: os clipes da principal ficam sempre colados; as sobreposições ficam livres.
- Inspetor com abas por contexto (Vídeo / Áudio / Velocidade / Animação / Ajuste) e ◆ de keyframe ao lado de cada propriedade.
- Animações prontas de entrada, saída e loop (já temos entrada e saída) e curvas de velocidade prontas (montagem, herói, *bullet*...).
- Texto: modelos de estilo prontos e legendas automáticas com estilos.
- Tela inicial com projetos recentes (miniaturas), "Novo projeto" e proporção escolhida no início.
- Barra da timeline: dividir, apagar esquerda/direita, congelar, reverso, espelhar, recortar, além de ímã, *link* e zoom.

**Premiere: precisão e profundidade**
- **J/K/L** (para trás / pausa / para frente, com múltiplas velocidades), **I/O** para marcar entrada e saída, e inserir ou sobrescrever na agulha.
- Ferramentas da timeline: Seleção (V), Navalha (C), Ripple (B), Rolagem/Roll (N), Deslizar/Slip (Y), Deslocar/Slide (U), Ampliar.
- Alvo de trilha, travar trilha, altura de trilha ajustável, e clipe desativado (sem apagar).
- Controle de efeitos com keyframes **na própria lista de propriedades** (mini-timeline à direita) e editor de curvas de velocidade e valor.
- Marcadores com cor, nome e duração, exportados como capítulos.
- Sequência aninhada (agrupar clipes num "composto") e camada de ajuste.
- Áudio: medidor de nível (VU), ganho em dB, normalizar, *ducking* automático (o "Essential Sound").

## 7. Plano de fases (substitui E3–E5 do plano anterior)

Cada fase termina com testes (unitários e Xvfb), pacote dev e commit, como nas anteriores. A ordem prioriza a estrutura, porque keyframes e máscaras dependem dela.

### F0. Tela inicial e casca (CapCut) — feita (dez/2026)
- Tela inicial do FiMotion: projetos recentes com miniatura, duração e data; "Novo projeto" com proporção (16:9, 9:16, 1:1, 4:5...); abrir `.fimotion`; renomear, duplicar e excluir.
- Barra de categorias com ícones à esquerda (mídia, áudio, texto, formas, efeitos, transições, filtros, ajustes, legendas). As que ainda não têm conteúdo ficam ocultas, sem "em breve".
- Guias de layout no palco (zona segura, TikTok/Reels/Shorts).

### F1. Fundação de edição (OpenCut) — feita (dez/2026)
- Migrações do `.fimotion` por versão, com testes.
- **Registro de ações e atalhos** com a janela "Atalhos", perfis "Padrão" e "Premiere", e menu de contexto na timeline.
- **Registro de propriedades** para o inspetor gerado por ele; desfazer agrupado durante o arraste.
- Trilha principal explícita e capacidades por trilha; travar trilha; altura de trilha.

Como ficou a F0+F1:
- `.fimotion` versão 2: `vedit/migrate.rs` sobe projetos antigos um passo por versão (v1→v2 marca a trilha principal e deixa a principal "livre", para não mexer na montagem), recusa arquivos de versões mais novas e tem teste com um projeto v1 real.
- Trilha principal (`Track.main`) só aceita vídeo e foto; com "Principal colada" (`Project.magnetic`, padrão em projetos novos, como no CapCut) os clipes dela ficam juntos: excluir, aparar e mudar a velocidade puxam os seguintes, e arrastar um clipe para ela o encaixa entre os outros (`move_to_main`). O ímã virou só "Encaixe".
- Trilha travada (`Track.locked`): os itens não são selecionados nem mudados (linha do tempo, palco, efeitos). Altura das trilhas em três tamanhos.
- Registro de ações (`editor/actions.rs`, no molde de `actions/definitions.ts`): 33 ações, perfis Padrão (CapCut) e Premiere, teclas próprias gravadas nas configurações; janela "Atalhos de teclado" (Ctrl+Alt+K) para trocar o perfil e gravar teclas. Menus e dicas mostram a tecla do mapa atual. Q/W (dividir e apagar à esquerda/direita) entraram já aqui.
- Registro de propriedades (`vedit/props.rs`): caminho estável por propriedade (`transform.x`, `color.exposure`…), faixa, padrão e formato; o inspetor de posição, tamanho, giro, opacidade, volume, recorte e cor é gerado por ele (clique duplo volta ao padrão). O desfazer já agrupava o arraste (o gesto fecha ao soltar).
- Tela inicial (`editor/home.rs`): criar com a proporção, importar mídia ou soltar arquivos, abrir; grade dos projetos com miniatura (gravada ao sair do projeto), duração, proporção e data; buscar, ordenar, renomear, duplicar, mostrar na pasta e excluir. A casa no topo do editor volta para ela.
- Trilho de categorias à esquerda: Mídia, Áudio, Texto, Formas, Efeitos, Filtros e Transições. Efeitos e Filtros mostram a prévia numa cena de exemplo (pelo mesmo código da exportação) e aplicam nos itens selecionados. Ajustes não têm aba (ficam no inspetor); Legendas ganhou aba na F6.
- Guias de composição no palco: regra dos terços, margens de segurança (90%/80%) e áreas cobertas no Reels/TikTok/Shorts.

### F2. Timeline profissional (Premiere + OpenCut) — feita (dez/2026)
- Modo ripple ligável (por diff) também fora da principal, congelar quadro, reverso (Q/W já entraram na F1).
- Ferramentas Navalha, Roll, Slip e Slide; J/K/L; marcar I/O e inserir/sobrescrever.
- Snapping em bordas, agulha, marcadores e keyframes, com limiar em pixels.
- Marcadores (nota, cor, duração) e capítulos no MP4/MKV.
- Miniaturas nos clipes e forma de onda no áudio; recuperar o áudio separado.

Como ficou a F2:
- Núcleo (`vedit/project.rs`): `Project.ripple` (aparar e excluir puxam os seguintes da mesma trilha; extrair puxa todas), `roll`, `slip`, `slide`, `insert_ripple`, `overwrite`, `lift_range` (levantar/extrair entre I e O, levando os marcadores), `freeze` (abre 3 s e põe a foto do quadro com as propriedades do clipe), `set_reversed` (guarda o trecho original em `reverse_of`, para voltar na hora), áudio separado com `linked` e `restore_audio`. Tudo com testes de unidade.
- Marcadores (`Marker{time, duration, note, color}`) gravados no `.fimotion` sem mudar a versão (campos opcionais). Viram capítulos no MP4/MKV: `FlVWriterOptions` ganhou `chapters` (C++ cria `AVChapter` antes do cabeçalho); a exportação também aceita só o trecho entre I e O. Teste com ffprobe.
- Reverso: `render::reverse_clip` decodifica em blocos de até ~256 MB do fim para o começo e grava H.264 com o áudio invertido (o decodificador só busca para trás pelo quadro-chave anterior, então inverter na prévia seria lento demais). Congelar usa `render::save_frame` (PNG). Teste de ouro confere os quadros 74−k.
- Interface: ferramentas Seleção/Navalha/Roll/Slip/Slide na barra, botão Ripple, J/K/L com 1×-8× (para trás por busca manual), I/O na régua, inserir/sobrescrever pela aba Mídia, marcadores na régua com janelinha de nota/cor/duração, 25 ações novas no registro (duas categorias novas: Ferramentas e Marcas).
- Encaixe: bordas, agulha, marcadores (início e fim) e I/O, com limiar em pixels. Keyframes entraram no encaixe na F3.
- Tira de quadros (`editor/strip.rs`): uma thread decodifica quadros de 64 px por posição (cache LRU de 900 texturas, só os pedidos mais novos); outra lê os picos de áudio a cada 10 ms para a forma de onda real (com ganho e fades desenhados por cima).
- Sem teste no Windows; o Slide foi testado no núcleo, não arrastando na interface.

### F3. Keyframes — feita (dez/2026)
- Canais por propriedade (posição, escala, rotação, opacidade, volume, cor, parâmetros de efeito) com linear, *hold* e bezier.
- ◆ no inspetor, keyframes no clipe da timeline, e mini-timeline no inspetor (estilo Controle de Efeitos do Premiere).
- Editor de curvas com predefinições de suavização (as do CapCut).
- Divisão e aparo preservando os canais.

Como ficou a F3:
- Núcleo (`vedit/keyframe.rs`): `Channel { keys: [Key { t, v, ease }] }` por caminho de propriedade em `Item::channels` (gravado no `.fimotion` sem mudar a versão; some quando vazio). Tempo relativo ao início do item; extrapolação "hold". Curvas: `Hold`, `Linear` e `Bezier([x1, y1, x2, y2])` no formato do CSS `cubic-bezier` (Newton com bisseção), que aceita y fora de 0..1 para ricochete. Em vez das alças/tangentes por chave do OpenCut, cada chave guarda a curva até a próxima: o editor fica simples (duas alças) e cobre as curvas prontas do CapCut.
- Registro (`props.rs`): entraram `filter.amount` e `effects.<tipo>` (intensidade de cada efeito); `Item::at(t)` devolve o item com os valores do instante (`Cow`, sem cópia quando não há chaves), usado pelo compositor, pela geometria do palco e pelo mixer (volume por amostra). `set_value` grava chave quando a propriedade é animada; `toggle_key`, `move_keys`, `set_ease`, `remove_keys`, `split_channels`.
- Edição: dividir corta os canais com uma chave na fronteira (`Channel::split`), aparar o começo e o roll/slide deslocam as chaves (ficam presas ao conteúdo), a velocidade escala os tempos, e congelar grava os valores do instante sem canais.
- Interface: ◆ ‹ › em cada propriedade do inspetor (Geral, Cor, Efeitos); mexer no valor ou no palco com a propriedade animada cria a chave no cursor. Aba Animar com a mini-linha do tempo (linha "Todas" + uma por propriedade; clicar, arrastar sem passar das vizinhas, menu com as curvas e excluir) e o editor de curvas. Losangos no clipe escolhido da linha do tempo (clicar leva o cursor, arrastar move todas as chaves daquele instante) e no encaixe. Ações Alt+K, Alt+←/→.
- Testes: canal (interpolação, bezier, set/remove/move/split), item (chaves, serde), projeto (dividir, aparar, velocidade, congelar), compositor (opacidade e posição animadas) e áudio real (volume animado no mixer).
- Pendente: a curva de um trecho cortado pela divisão é aproximada (a mesma nos dois lados, como no OpenCut); a mini-linha do tempo não tem zoom próprio; nada testado no Windows.

### F4. Máscaras, camadas de ajuste e mesclagem (feita, dez/2026)
- Máscaras prontas e livre (bezier), com *feather*, expandir e inverter; keyframes na máscara.
- Item "Ajuste" (camada de ajuste) que aplica cor e efeitos a tudo abaixo.
- Os 17 modos de mesclagem.

Como ficou a F4:
- Máscaras (`vedit/mask.rs`): `Item::mask: Option<Mask>` com tipo (Retângulo com cantos, Elipse, Losango, Estrela, Coração, Cinema, Divisão, Livre), centro/tamanho em frações da caixa do item (acompanha mover, escalar e girar o item), giro, suavizar, expandir e inverter. A cobertura vem de uma distância com sinal (SDF), como no OpenCut: analítica para retângulo/elipse/cinema/divisão; para os polígonos (losango, estrela, coração, livre) a distância é calculada numa grade de até ~300 amostras e interpolada, o que deixa o custo igual ao das formas analíticas (~40 ms por quadro 1080p na CPU, o mesmo de uma camada sem máscara). A livre é um caminho fechado de pontos "curva" (bezier com tangentes automáticas de Catmull-Rom) ou "canto"; não há alças manuais por ponto. Aplicada no `draw_masked` do compositor, por pixel, no espaço da camada.
- Keyframes: `mask.x`, `mask.y`, `mask.w`, `mask.h`, `mask.rotation`, `mask.round`, `mask.feather`, `mask.expand` no registro de propriedades. Os pontos da livre não são animáveis.
- Camada de ajuste: `ItemKind::Adjust { duration }`. No compositor, o quadro montado até ali passa por `fx::apply` (cor, filtro, LUT, efeitos) e volta por cima com a opacidade, a mesclagem e a máscara do item (máscara no espaço da tela). Não tem posição/tamanho próprios e não é escolhida clicando na prévia. Efeitos de movimento (Ken Burns, rolagem) ficam de fora.
- Mesclagem: 17 modos do W3C Compositing (Normal; Escurecer, Multiplicar, Escurecer cor; Clarear, Tela, Clarear cor, Adicionar; Sobrepor, Luz suave, Luz forte; Diferença, Exclusão; Matiz, Saturação, Cor, Luminosidade). Os nomes antigos do `.fimotion` (`Screen`, `Multiply`, `Overlay`) continuam valendo.
- Interface: aba Máscara no inspetor; na prévia, com a aba aberta, contorno amarelo, contorno tracejado do suavizar, alças de mover/largura/altura/canto/girar e os pontos da livre. Camada de ajuste no topo da aba Formas. Mesclagem num menu agrupado com dica de cada modo.
- Testes: máscaras (todas as formas, suavizar, expandir, inverter, girar, livre com curva/canto, serde), valores de referência dos 17 modos, máscara no compositor (inclusive animada), camada de ajuste (opacidade, máscara, duração, camada acima não afetada) e propriedades da máscara.
- Pendente: alças bezier manuais na máscara livre; máscara de texto (a do OpenCut); camadas de ajuste também processam a área fora da máscara (custo, não resultado); nada testado no Windows.

### F5. Desempenho (GPU) — feita, dez/2026
- Compositor wgpu (o egui já usa wgpu), com efeitos como passes, no modelo do `crates/effects` do OpenCut. A CPU fica como alternativa e como referência dos testes de ouro.
- Proxies automáticos para 4K/HEVC e cache de miniaturas.

Como ficou a F5:
- O compositor virou plano + execução: `compose::plan` resolve o projeto (camadas, keyframes, animações, transições, imagens, textos, máscaras) e o plano é desenhado pela CPU (`run_cpu`, o código de antes) ou pela placa (`vedit/gpu.rs`). Assim os dois caminhos nunca divergem na lógica, só nas contas de pixel.
- Placa: wgpu 27 (a mesma do egui), DirectX 12 ou Vulkan no Windows, Vulkan ou OpenGL no Linux; um dispositivo por processo, com a melhor placa (dedicada > integrada); rasterizadores de software (WARP, llvmpipe) são recusados, porque perdem para a CPU dividindo o processador com a decodificação.
- Passos (WGSL): composição de camada (transformação inversa, cobertura de borda, as 17 mesclagens, máscaras por SDF — retângulo, elipse, cinema e divisão calculados no shader, polígonos pela grade de distâncias enviada como textura), cor (fundo verde, ajustes, filtros, LUT 3D, P&B, sépia, VHS, vinheta, escurecer/clarear das transições), desfoque igual ao da CPU (pré-multiplica, reduz pela metade, 3× caixa, amplia), brilho e deslocamento de cor do VHS. O glitch continua na CPU (só a camada que o usa).
- Texturas de imagens, textos e formas ficam guardadas enquanto o `Arc` existir; quadros de vídeo são enviados a cada quadro; texturas de trabalho voltam a um *pool*.
- Alternativa automática: qualquer erro do driver, de validação ou pânico desliga a placa no processo e o quadro sai pela CPU (aviso no menu Desempenho). Opção do usuário para desligar; `FILUME_GPU=off|force`.
- Testes de ouro: 30 casos (transformações, 17 mesclagens, todas as máscaras, cada efeito na camada e na camada de ajuste, fundo desfocado, transições) comparando placa × CPU; diferença máxima medida de 3 níveis em 255, média ≤ 0,09. Sem placa, os testes avisam e passam.
- Medida (aqui, só com llvmpipe, sem placa real): 1080p com 4 camadas + ajuste, CPU 137 ms, llvmpipe 86 ms. Numa placa real o esperado é bem menos, mas não foi medido.
- Proxies (`vedit/proxy.rs`): vídeos 4K, ou H.265/AV1/VP9/ProRes/50-60 qps acima de 720p, ganham em segundo plano uma cópia H.264 de 1280 px (GOP de 2 s) em `<dados>/cache/fimotion/proxies`, identificada por caminho + tamanho + data. A prévia e a tira de miniaturas usam o proxy assim que fica pronto; a exportação lê sempre o original. O núcleo C++ passou a informar o codec (`FlVMediaInfo.codec`).
- Cache em disco das miniaturas da tira (um pacote por arquivo) e dos picos da forma de onda: reabrir um projeto não decodifica tudo de novo. Limites: 20 GB de proxies, 400 MB de miniaturas (sai o mais antigo).
- Interface: botão Desempenho na barra do palco (placa usada, liga/desliga placa e proxies, situação de cada proxy com anel de progresso, tamanho do cache e "Limpar o cache").
- Pendente: prévia sem cópia de volta para a CPU (textura compartilhada com o egui-wgpu); decodificação por hardware; encoder de hardware; nada testado no Windows nem numa placa real.

### F6. Texto, legendas e áudio — feita, dez/2026
- Legendas automáticas (whisper, que já existe no FiPlay) dentro do editor, numa trilha de legendas, com estilos prontos; importar e exportar SRT/ASS.
- Editar pela transcrição e remover silêncios.
- Áudio: *crossfade* nas transições, medidor VU, normalizar (LUFS), *ducking*, redução de ruído (RNNoise).
- Composto/sequência aninhada (as "cenas" do OpenCut).

Como ficou a F6:
- Projeto v3 (migração sem perdas): trilha de legendas (`Track.captions`, só aceita texto), palavras com tempo em cada legenda (`Item.words`), estilo com cor de destaque (`TextStyle.highlight`), `Item.duck` (dB), `Item.denoise` (0..1), sequências (`Project.sequences`) e o item `Compound`.
- Aba Legendas no trilho, com três partes. **Legendas**: reconhece a fala de cada arquivo com o whisper (idioma, precisão, download do componente e do modelo; tudo local, com cache em `cache/fimotion/transcricoes`), gera as legendas com 7 estilos prontos (4 marcam a palavra falada, como no CapCut), letras por linha e número de linhas; importa SRT/VTT/ASS (com o estilo do ASS) e exporta SRT/ASS/VTT. **Texto**: a transcrição como texto corrido; clique vai até a palavra, Shift/Ctrl+clique seleciona, Delete corta o trecho da linha do tempo (todas as trilhas destravadas, com respiro), "Marcar vícios" seleciona é/hã/tipo/né e repetições; as legendas encolhem junto e perdem as palavras cortadas, sem se partir. **Pausas**: remove silêncios abaixo de um nível (LUFS), a partir de uma duração, com respiro em cada ponta; lista as pausas antes de cortar.
- Exportar: opção de gravar o `.srt` ao lado do vídeo e de padronizar o volume em -14 LUFS (pré-passagem de medição; o pico fica em até -1 dBFS).
- Áudio: *crossfade* de potência igual na janela da transição (usa as sobras do arquivo além do corte; sem sobra, aquele lado fica mudo); medição BS.1770 (ponderação K, blocos de 400 ms, portas -70/-10) em segundo plano com cache; "Normalizar volume" no inspetor (-14 LUFS); "Abaixar quando houver fala" (*ducking* pela fala dos outros itens, ataque 150 ms, soltura 450 ms); "Reduzir ruído" com intensidade (RNNoise em Rust puro, `nnnoiseless`, BSD-3; o som limpo fica em cache como WAV); medidor de volume (pico e média por canal) na barra do palco.
- Composto: selecionar e "Criar composto" (Alt+G) vira um item só; clique duplo abre para editar (caminho e botão Voltar na linha do tempo), "Desfazer composto" devolve os itens. O conteúdo é desenhado como grupo isolado (mesclagens só dentro dele, como no Premiere), em até 6 níveis, e o som é uma submistura. Aparar o composto funciona como aparar um clipe. A fala dentro do composto aparece na transcrição e nas legendas no tempo de fora.
- Testes: legendas (marcação da palavra, SRT/VTT/ASS ida e volta, importação), transcrição (palavras seguem corte e velocidade, cortar fecha o vão e atualiza as legendas), LUFS contra a referência do BS.1770, curva do *ducking*, composto pixel a pixel e no som, e um teste de integração (exportação a -14 LUFS, *ducking*, silêncios, *crossfade*, redução de ruído de -34 dB).
- Pendente: legendas sem animação de entrada palavra a palavra (só o destaque); o reconhecimento não roda em trechos (sempre o arquivo inteiro); o *crossfade* não estica clipes sem sobra; o medidor de volume e o *ducking* pela interface não foram vistos funcionando (sem placa de som no teste); nada testado no Windows.

O antigo E5 (encoder de hardware, GIF, corte vertical inteligente) entra em F5/F6 conforme a prioridade.

## 8. Riscos

| Risco | Mitigação |
|---|---|
| Mudar o modelo (keyframes, trilha principal) quebra projetos salvos | Migrações com teste por versão, criadas na F1, antes de qualquer outra mudança |
| Inspetor gerado por registro ficar genérico demais | Registro para dados e layout; seções específicas continuam escritas à mão (o OpenCut faz o mesmo: `properties/registry.tsx`) |
| GPU indisponível ou com driver ruim | Manter o compositor CPU como alternativa automática (o OpenCut tem o *fallback* Canvas pelo mesmo motivo) |
| Atalhos do Premiere em conflito com os atuais (ex.: S divide hoje; no Premiere S é snap e Ctrl+K divide) | Perfis de atalhos: "Padrão" (o atual, mais Ctrl+B e Q/W do CapCut) e "Premiere" |
