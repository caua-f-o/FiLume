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

Próximo passo: redesenhar o editor tomando o CapCut e o OpenCut (github.com/OpenCut-app/OpenCut) como referência. Isso inclui uma tela inicial com os projetos.

Detalhes em `docs/plano-editor-fimotion.md`. O que falta:

### Pendências da E2
- O áudio não faz crossfade nas transições.
- Os efeitos rodam só no processador, sem GPU.

### E3. Recursos que o Clipchamp não tem
- Keyframes de posição, escala, rotação, opacidade e volume, com curvas de suavização.
- Reverso e congelar quadro.
- Ripple delete e timeline magnética opcional.
- Abaixar a música sob a voz (ducking) e normalizar o volume (LUFS).
- Marcadores na timeline e capítulos no MP4/MKV.
- Exportar e importar SRT.

### E4. IA local
- Legendas automáticas com whisper na trilha de legendas, editáveis e com estilo.
- Remover silêncios.
- Editar pela transcrição.
- Redução de ruído (RNNoise).
- Opcionais: texto para fala (Piper) e remoção de fundo de vídeo, que pode reaproveitar o `engine-matte`.

### E5. Desempenho e acabamento
- Compositor na GPU (wgpu).
- Exportação com encoder de hardware (NVENC, QSV, AMF).
- Visualizador de áudio, GIF e vídeo vertical com corte inteligente.
