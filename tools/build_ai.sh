#!/usr/bin/env bash
# Motor de IA do FiIMG e seus modelos:
#   1. ncnn 20250503 (Tencent, BSD-3) compilado como biblioteca estática, com
#      Vulkan (placa de vídeo de qualquer marca) carregado em tempo de execução
#      pelo próprio ncnn (NCNN_SIMPLEVK): sem driver Vulkan, usa só a CPU.
#   2. core/upscale/engine.cpp ligado a ele numa DLL pequena ("engine-ai":
#      filume_ai.dll / libfilume_ai.so) que o núcleo abre só quando uma
#      ferramenta de IA é usada (como o whisper e o libmpv).
#   3. "ampliacao" (engine-upscale): modelos Real-ESRGAN (BSD-3) convertidos
#      para o ncnn por tools/upscale/to_ncnn.py (python3 com torch e numpy).
#   4. "recorte" (engine-matte): BiRefNet_lite (MIT) convertido por
#      tools/matte/export.py + pnnx + tools/matte/packbin.py (python3 com
#      torch, torchvision, timm, kornia, einops, transformers, safetensors e o
#      pnnx 20261020 do pip).
#   5. "rostos" (engine-faces): RetinaFace MobileNet0.25 (facexlib, MIT) e
#      GFPGAN v1.4 (TencentARC, Apache-2.0; arquitetura "clean", sem o código
#      NVIDIA de licença não comercial) convertidos por tools/faces/export.py
#      + pnnx (python3 com torch e torchvision).
# Fonte do ncnn: o zip "full-source" da versão (inclui o glslang).
# Saída: dist-extra/ai/{linux,windows}/ (motor), dist-extra/ai/upscale/ e
# dist-extra/ai/matte/ (modelos)
# Uso: tools/build_ai.sh <pasta de trabalho> [linux|windows|todos|ampliacao|recorte|rostos]
set -euo pipefail
WORK=$(realpath -m "${1:?pasta de trabalho}")
WHICH=${2:-todos}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
NCNN_VER=20250503
mkdir -p "$WORK"
OUTROOT="$ROOT/dist-extra/ai"

fetch() { # url destino
  [ -s "$2" ] && return 0
  curl -fsSL --retry 3 -o "$2.part" "$1" && mv "$2.part" "$2"
}

SRC="$WORK/ncnn-$NCNN_VER"
if [[ ($WHICH == linux || $WHICH == windows || $WHICH == todos) && ! -d $SRC ]]; then
  fetch "https://github.com/Tencent/ncnn/releases/download/$NCNN_VER/ncnn-$NCNN_VER-full-source.zip" "$WORK/ncnn.zip"
  mkdir -p "$SRC" && (cd "$SRC" && unzip -q "$WORK/ncnn.zip")
fi

NCNN_OPTS=(-G Ninja -DCMAKE_BUILD_TYPE=Release -DNCNN_VULKAN=ON -DNCNN_SIMPLEVK=ON
  -DNCNN_OPENMP=ON -DNCNN_SHARED_LIB=OFF -DNCNN_BUILD_TOOLS=OFF
  -DNCNN_BUILD_EXAMPLES=OFF -DNCNN_BUILD_BENCHMARK=OFF -DNCNN_BUILD_TESTS=OFF
  -DNCNN_PYTHON=OFF -DNCNN_INT8=OFF -DNCNN_BF16=OFF -DNCNN_PIXEL_DRAWING=OFF
  -DNCNN_RUNTIME_CPU=ON -DNCNN_AVX512=ON -DCMAKE_POSITION_INDEPENDENT_CODE=ON
)

engine() { # alvo compilador saída flags...
  local tgt=$1 cxx=$2 out=$3; shift 3
  local inst="$WORK/ncnn-$tgt/install"
  "$cxx" -O2 -std=c++17 -shared -fvisibility=hidden "$ROOT/core/upscale/engine.cpp" \
    -I"$inst/include/ncnn" -I"$inst/include" -o "$out" -Wl,--no-undefined \
    -Wl,--start-group "$inst"/lib/*.a -Wl,--end-group "$@"
}

if [[ $WHICH == linux || $WHICH == todos ]]; then
  B="$WORK/ncnn-linux"
  [ -f "$B/install/lib/libncnn.a" ] || {
    # OpenMP de verdade (libgomp): a emulação mínima do ncnn (NCNN_SIMPLEOMP)
    # produz resultados errados com várias threads nestas redes
    cmake -S "$SRC" -B "$B/build" "${NCNN_OPTS[@]}" -DNCNN_SIMPLEOMP=OFF -DCMAKE_INSTALL_PREFIX="$B/install"
    cmake --build "$B/build" -j"$(nproc)" && cmake --install "$B/build" >/dev/null
  }
  mkdir -p "$OUTROOT/linux"
  engine linux g++ "$OUTROOT/linux/libfilume_ai.so" -fPIC -fopenmp -lpthread -ldl
  strip --strip-unneeded "$OUTROOT/linux/libfilume_ai.so"
fi

if [[ $WHICH == windows || $WHICH == todos ]]; then
  cat > "$WORK/mingw.cmake" <<'T'
set(CMAKE_SYSTEM_NAME Windows)
set(CMAKE_SYSTEM_PROCESSOR AMD64)
set(CMAKE_C_COMPILER x86_64-w64-mingw32-gcc-posix)
set(CMAKE_CXX_COMPILER x86_64-w64-mingw32-g++-posix)
set(CMAKE_RC_COMPILER x86_64-w64-mingw32-windres)
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
T
  B="$WORK/ncnn-windows"
  [ -f "$B/install/lib/libncnn.a" ] || {
    cmake -S "$SRC" -B "$B/build" "${NCNN_OPTS[@]}" -DCMAKE_TOOLCHAIN_FILE="$WORK/mingw.cmake" \
      -DNCNN_SIMPLEOMP=OFF -DCMAKE_INSTALL_PREFIX="$B/install"
    cmake --build "$B/build" -j"$(nproc)" && cmake --install "$B/build" >/dev/null
  }
  mkdir -p "$OUTROOT/windows"
  # runtime do GCC e pthreads embutidos: a DLL só depende do Windows
  engine windows x86_64-w64-mingw32-g++-posix "$OUTROOT/windows/filume_ai.dll" \
    -fopenmp -static-libgcc -static-libstdc++ -Wl,--exclude-libs,ALL \
    -Wl,-Bstatic -lgomp -lwinpthread -Wl,-Bdynamic
  x86_64-w64-mingw32-strip --strip-unneeded "$OUTROOT/windows/filume_ai.dll"
fi

if [[ $WHICH == ampliacao || $WHICH == todos ]]; then
  M="$OUTROOT/upscale" R=https://github.com/xinntao/Real-ESRGAN/releases/download
  mkdir -p "$M" "$WORK/pth"
  fetch "$R/v0.1.0/RealESRGAN_x4plus.pth" "$WORK/pth/RealESRGAN_x4plus.pth"
  fetch "$R/v0.2.2.4/RealESRGAN_x4plus_anime_6B.pth" "$WORK/pth/RealESRGAN_x4plus_anime_6B.pth"
  fetch "$R/v0.2.5.0/realesr-general-x4v3.pth" "$WORK/pth/realesr-general-x4v3.pth"
  fetch "$R/v0.2.5.0/realesr-general-wdn-x4v3.pth" "$WORK/pth/realesr-general-wdn-x4v3.pth"
  T="$ROOT/tools/upscale/to_ncnn.py"
  python3 "$T" x4plus "$WORK/pth/RealESRGAN_x4plus.pth" "$M/foto" --fp16
  python3 "$T" anime "$WORK/pth/RealESRGAN_x4plus_anime_6B.pth" "$M/ilustracao" --fp16
  # o modelo rápido vai em fp32: o grau de remoção de ruído mistura os dois pesos
  python3 "$T" general "$WORK/pth/realesr-general-x4v3.pth" "$M/rapido"
  python3 "$T" general "$WORK/pth/realesr-general-wdn-x4v3.pth" "$M/rapido-ruido"
  rm -f "$M/rapido-ruido.param"   # mesma estrutura do rápido
fi

if [[ $WHICH == recorte || $WHICH == todos ]]; then
  # BiRefNet_lite (ZhengPeng7, MIT), versão fixa do repositório no Hugging Face
  REV=aa62cd87eafb9cc43056d08ef3615a14628b831d
  H="https://huggingface.co/ZhengPeng7/BiRefNet_lite/resolve/$REV"
  D="$WORK/birefnet_lite"
  mkdir -p "$D" "$OUTROOT/matte"
  for f in birefnet.py BiRefNet_config.py model.safetensors; do fetch "$H/$f" "$D/$f"; done
  echo "4417d89795250e698c3cb0ae8df15743810065f646f48a694fdfa7ca052d0815  $D/model.safetensors" | sha256sum -c --quiet
  # o código do repositório é um pacote do transformers: import relativo
  sed -i 's/^from \.BiRefNet_config import/from BiRefNet_config import/' "$D/birefnet.py"
  C="$WORK/recorte-conv"
  mkdir -p "$C"
  python3 "$ROOT/tools/matte/export.py" "$D" "$C/birefnet.pt" 1024
  (cd "$C" && pnnx birefnet.pt inputshape=[1,3,1024,1024] fp16=1 >pnnx.log 2>&1)
  if grep -q "^ignore" "$C/pnnx.log"; then echo "erro: operações sem conversão para o ncnn (veja $C/pnnx.log)" >&2; exit 1; fi
  # o ncnn do motor (20250503) não avalia "0n" em expressões de Reshape; a
  # entrada é fixa (1024²), então esses tamanhos viram constantes
  sed -E 's/6="1,1,\/\/\(([0-9]+),0n\),0n"/0=1 1=1 2=\1/' "$C/birefnet.ncnn.param" > "$OUTROOT/matte/recorte.param"
  if grep -q '0n' "$OUTROOT/matte/recorte.param"; then echo "erro: expressão de Reshape não suportada" >&2; exit 1; fi
  python3 "$ROOT/tools/matte/packbin.py" "$C/birefnet.ncnn.param" "$C/birefnet.ncnn.bin" "$OUTROOT/matte/recorte.bin"
fi

if [[ $WHICH == rostos || $WHICH == todos ]]; then
  D="$WORK/faces-src" C="$WORK/faces-conv" F="$OUTROOT/faces"
  mkdir -p "$D" "$C" "$F"
  # código das arquiteturas em versões fixas (só os .py; sem basicsr/facexlib)
  G=https://raw.githubusercontent.com/TencentARC/GFPGAN/7552a7791caad982045a7bbe5634bbf1cd5c8679
  X=https://raw.githubusercontent.com/xinntao/facexlib/260620ae93990a300f4b16448df9bb459f1caba9
  fetch "$G/gfpgan/archs/gfpganv1_clean_arch.py" "$D/TencentARC_GFPGAN_master_gfpgan_archs_gfpganv1_clean_arch.py"
  fetch "$G/gfpgan/archs/stylegan2_clean_arch.py" "$D/TencentARC_GFPGAN_master_gfpgan_archs_stylegan2_clean_arch.py"
  fetch "$X/facexlib/detection/retinaface_net.py" "$D/xinntao_facexlib_master_facexlib_detection_retinaface_net.py"
  fetch https://github.com/TencentARC/GFPGAN/releases/download/v1.3.0/GFPGANv1.4.pth "$D/GFPGANv1.4.pth"
  fetch https://github.com/xinntao/facexlib/releases/download/v0.1.0/detection_mobilenet0.25_Final.pth "$D/det.pth"
  echo "e2cd4703ab14f4d01fd1383a8a8b266f9a5833dacee8e6a79d3bf21a1b6be5ad  $D/GFPGANv1.4.pth" | sha256sum -c --quiet
  python3 "$ROOT/tools/faces/export.py" "$D" "$D/GFPGANv1.4.pth" "$D/det.pth" "$C" 1024
  # detector em fp32 (pequeno; em fp16 as caixas perdem precisão)
  (cd "$C" && pnnx detectar.pt inputshape=[1,3,1024,1024] fp16=0 >det.log 2>&1)
  (cd "$C" && pnnx restaurar.pt inputshape=[1,3,512,512] fp16=1 >res.log 2>&1)
  if grep -q "^ignore" "$C/det.log" "$C/res.log"; then echo "erro: operações sem conversão (veja $C/*.log)" >&2; exit 1; fi
  cp "$C/detectar.ncnn.param" "$F/detectar.param"
  cp "$C/detectar.ncnn.bin" "$F/detectar.bin"
  # o ncnn do motor não avalia "0w,0n": a entrada é fixa (estilo 1×512)
  sed 's/6="0w,0n"/0=512 1=1/' "$C/restaurar.ncnn.param" > "$F/restaurar.param"
  if grep -q '0n' "$F/restaurar.param" "$F/detectar.param"; then echo "erro: expressão de Reshape não suportada" >&2; exit 1; fi
  cp "$C/restaurar.ncnn.bin" "$F/restaurar.bin"   # já em fp16; sem blocos repetidos
  fetch "$G/LICENSE" "$WORK/GFPGAN-LICENSE.txt"
  fetch "$X/LICENSE" "$WORK/facexlib-LICENSE.txt"
  cp "$WORK/GFPGAN-LICENSE.txt" "$OUTROOT/LICENCA-GFPGAN.txt"
  cp "$WORK/facexlib-LICENSE.txt" "$OUTROOT/LICENCA-facexlib.txt"
fi

# licenças: ncnn (BSD-3, com os componentes de terceiros listados nele),
# glslang (compila os shaders Vulkan; BSD/MIT/Apache-2.0), Real-ESRGAN (BSD-3)
# e BiRefNet (MIT)
if [[ -d $SRC ]]; then
  cp "$SRC/LICENSE.txt" "$OUTROOT/LICENCA-ncnn.txt"
  cp "$SRC/glslang/LICENSE.txt" "$OUTROOT/LICENCA-glslang.txt"
fi
fetch https://raw.githubusercontent.com/xinntao/Real-ESRGAN/master/LICENSE "$WORK/RealESRGAN-LICENSE.txt"
cp "$WORK/RealESRGAN-LICENSE.txt" "$OUTROOT/LICENCA-Real-ESRGAN.txt"
fetch https://raw.githubusercontent.com/ZhengPeng7/BiRefNet/main/LICENSE "$WORK/BiRefNet-LICENSE.txt"
cp "$WORK/BiRefNet-LICENSE.txt" "$OUTROOT/LICENCA-BiRefNet.txt"
echo "dist-extra/ai: $(cd "$OUTROOT" && find . -type f | sort | tr '\n' ' ')"
