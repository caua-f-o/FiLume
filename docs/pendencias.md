# Pendências para depois

Itens separados para adicionar mais tarde. Nada aqui está começado.

## FiIMG

### U5. Restauração de rostos: feita
- No painel Melhorar resolução, opção "Restaurar rostos" (módulo `engine-faces`).
- Usa RetinaFace (MIT) para achar os rostos, alinhamento FFHQ, GFPGAN v1.4 (Apache-2.0) e máscara elíptica de borda suave.
- Melhorias possíveis:
  - segmentação do rosto (parsing) para a máscara;
  - detectar em blocos rostos muito pequenos em fotos enormes;
  - usar a foto original como fonte do rosto em vez da já ampliada.

## FiMotion: editor de vídeo

Desde a separação, o FiMotion (`apps/filume-motion`) é só o editor. O player, o Dividir, o Comprimir, a legenda automática e a associação de vídeos ficaram no FiVID (`apps/filume-vid`).

Próximo passo: as fases F0–F6 de `docs/estudo-opencut.md` (estudo do código do OpenCut; CapCut e Premiere como referências gerais):
- F0. Tela inicial com projetos, barra de categorias à esquerda, guias de layout.
- F1. Migrações do `.fimotion`, registro de ações e atalhos (perfis Padrão e Premiere), registro de propriedades, trilha principal explícita.
- F2. Ripple ligável, Q/W, congelar, reverso, Navalha/Roll/Slip/Slide, J/K/L, I/O, marcadores e capítulos, miniaturas e forma de onda.
- F3. Keyframes por propriedade (linear, hold, bezier) com editor de curvas.
- F4. Máscaras, camada de ajuste, 17 modos de mesclagem.
- F5. Compositor na GPU (wgpu) e proxies.
- F6. Legendas automáticas no editor, SRT/ASS, editar pela transcrição, remover silêncios, áudio (crossfade, LUFS, ducking, RNNoise), sequência aninhada.

Pendências da E2, que entram nessas fases:
- O áudio não faz crossfade nas transições (F6).
- Os efeitos rodam só no processador, sem GPU (F5).

Ainda sem fase: texto para fala (Piper) e remoção de fundo de vídeo (pode reaproveitar o `engine-matte`); encoder de hardware (NVENC, QSV, AMF), GIF e corte vertical inteligente.
