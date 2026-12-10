#!/usr/bin/env bash
# Motor de ampliação com IA do FiIMG ("engine-upscale"):
#   1. ncnn 20250503 (Tencent, BSD-3) compilado como biblioteca estática, com
#      Vulkan (placa de vídeo de qualquer marca) carregado em tempo de execução
#      pelo próprio ncnn (NCNN_SIMPLEVK): sem driver Vulkan, usa só a CPU.
#   2. core/upscale/engine.cpp ligado a ele numa DLL pequena
#      (filume_upscale.dll / libfilume_upscale.so) que o núcleo abre só quando o
#      usuário amplia uma imagem (como o whisper e o libmpv).
#   3. modelos Real-ESRGAN (BSD-3) convertidos para o ncnn por
#      tools/upscale/to_ncnn.py (requer python3 com torch e numpy).
# Fonte do ncnn: o zip "full-source" da versão (inclui o glslang).
# Saída: dist-extra/upscale/{linux,windows}/ e dist-extra/upscale/models/
# Uso: tools/build_upscale.sh <pasta de trabalho> [linux|windows|todos|modelos]
set -euo pipefail
WORK=$(realpath -m "${1:?pasta de trabalho}")
WHICH=${2:-todos}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
NCNN_VER=20250503
mkdir -p "$WORK"
OUTROOT="$ROOT/dist-extra/upscale"

fetch() { # url destino
  [ -s "$2" ] && return 0
  curl -fsSL --retry 3 -o "$2.part" "$1" && mv "$2.part" "$2"
}

SRC="$WORK/ncnn-$NCNN_VER"
if [[ $WHICH != modelos && ! -d $SRC ]]; then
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
  engine linux g++ "$OUTROOT/linux/libfilume_upscale.so" -fPIC -fopenmp -lpthread -ldl
  strip --strip-unneeded "$OUTROOT/linux/libfilume_upscale.so"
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
  engine windows x86_64-w64-mingw32-g++-posix "$OUTROOT/windows/filume_upscale.dll" \
    -fopenmp -static-libgcc -static-libstdc++ -Wl,--exclude-libs,ALL \
    -Wl,-Bstatic -lgomp -lwinpthread -Wl,-Bdynamic
  x86_64-w64-mingw32-strip --strip-unneeded "$OUTROOT/windows/filume_upscale.dll"
fi

if [[ $WHICH == modelos || $WHICH == todos ]]; then
  M="$OUTROOT/models" R=https://github.com/xinntao/Real-ESRGAN/releases/download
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
# licenças: ncnn (BSD-3, com os componentes de terceiros listados nele),
# glslang (compila os shaders Vulkan; BSD/MIT/Apache-2.0) e Real-ESRGAN (BSD-3)
if [[ -d $SRC ]]; then
  cp "$SRC/LICENSE.txt" "$OUTROOT/LICENCA-ncnn.txt"
  cp "$SRC/glslang/LICENSE.txt" "$OUTROOT/LICENCA-glslang.txt"
fi
fetch https://raw.githubusercontent.com/xinntao/Real-ESRGAN/master/LICENSE "$WORK/RealESRGAN-LICENSE.txt"
cp "$WORK/RealESRGAN-LICENSE.txt" "$OUTROOT/LICENCA-Real-ESRGAN.txt"
echo "upscale: $(cd "$OUTROOT" 2>/dev/null && find . -type f | sort | tr '\n' ' ')"
