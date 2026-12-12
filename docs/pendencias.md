# Pendências para depois

Itens separados para adicionar mais tarde. Nada aqui está começado.

## FiIMG

### U5. Restauração de rostos (módulo opcional)
- Componente baixável à parte (`engine-faces`), nunca obrigatório. Usa o mesmo Motor de IA (`engines/ai`).
- Como funciona: detecta os rostos, restaura cada um com um modelo do tipo GFPGAN ou RestoreFormer e cola de volta com uma borda suave.
- Opção "Restaurar rostos" no painel Melhorar resolução, desligada por padrão.
- Licenças: só modelos com licença compatível com GPL-3.0. CodeFormer (licença não comercial S-Lab) não pode entrar.

## FiMotion: editor de vídeo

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
