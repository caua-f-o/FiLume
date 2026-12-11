# Ampliação com IA (FiIMG) — motor e modelos

## Peças

| Peça | Origem | Licença |
|---|---|---|
| ncnn 20250503 (inferência; Vulkan carregado em tempo de execução) | Tencent | BSD-3 (+ componentes listados no LICENSE.txt dele) |
| glslang (compila os shaders Vulkan, embutido no ncnn) | Khronos | BSD/MIT/Apache-2.0 (+ parte GPL-3 com exceção do Bison) |
| RealESRGAN_x4plus → `foto` | xinntao/Real-ESRGAN v0.1.0 | BSD-3 |
| RealESRGAN_x4plus_anime_6B → `ilustracao` | v0.2.2.4 | BSD-3 |
| realesr-general-x4v3 → `rapido` | v0.2.5.0 | BSD-3 |
| realesr-general-wdn-x4v3 → `rapido-ruido` (só os pesos) | v0.2.5.0 | BSD-3 |

Tudo compatível com a GPL-3. Modelos com licença não comercial (4x-UltraSharp,
CodeFormer etc.) **não** podem entrar.

## Como é gerado

`tools/build_ai.sh <pasta> [linux|windows|todos|ampliacao|recorte]`

- ncnn estático + `core/upscale/engine.cpp` → `filume_ai.dll` (motor de IA compartilhado com a remoção de fundo, em `engines/ai/`) (Windows: só
  KERNEL32 e msvcrt; runtime do GCC e libgomp embutidos) ou
  `libfilume_ai.so` (testes no Linux).
- `to_ncnn.py` escreve o grafo do ncnn direto dos pesos PyTorch (o pnnx estoura
  a memória no x4plus). `foto` e `ilustracao` em fp16 (metade do tamanho);
  `rapido` em fp32 porque o grau de ruído mistura os dois pesos ao abrir.
- **OpenMP**: precisa ser a libgomp. A emulação do ncnn (`NCNN_SIMPLEOMP`) dá
  resultado errado com mais de uma thread nessas redes (listras).

## Medições (CPU, 4 núcleos, sem placa de vídeo)

Conversão: saída do ncnn vs PyTorch original, mesma entrada — diferença máxima
0,0008 (fp16) e 0,000001 (fp32), menos de 1/255.

Qualidade (12 fotos Kodak 768×512, reduzidas 4× + JPEG q70, ampliadas 4× de
volta, comparadas com o original; LPIPS mede a diferença percebida, menor é
melhor):

| método | PSNR | SSIM | LPIPS |
|---|---|---|---|
| bicúbico | 23,85 | 0,639 | 0,602 |
| Lanczos | 23,89 | 0,640 | 0,606 |
| Rápido | 23,17 | 0,659 | 0,365 |
| **Foto** | 23,46 | 0,648 | **0,278** |
| Ilustração | 23,09 | 0,643 | 0,352 |

O PSNR quase não muda (redes que reconstroem textura não minimizam a diferença
pixel a pixel); a diferença percebida cai pela metade.

Blocos: cada bloco leva 12 px de contexto descartados e se sobrepõe 8 px ao
vizinho com transição linear. Contra a imagem inteira de uma vez (Foto, 4×,
blocos de 96): média 0,87, nenhuma divisa visível. Sem a transição, com só 12 px
de contexto, havia diferenças de até 78 níveis numa linha (40 px de contexto
seriam necessários para chegar a 9, ao dobro do custo).

Velocidade na CPU (192×128 → 768×512): Foto 5 s, Ilustração 2 s, Rápido 0,2 s.
Na placa de vídeo é muito mais rápido (não medido aqui: sem GPU).

Testes: `cargo test -p filume-core --test upscale` (blocos vs inteiro, escala
fracionária = 4× + Lanczos, transparência sem halo, cancelar, entradas
inválidas, grau de ruído).
