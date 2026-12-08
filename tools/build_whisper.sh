#!/usr/bin/env bash
# Compila o motor de reconhecimento de fala (whisper.cpp 1.8.3, MIT) como
# bibliotecas dinâmicas, carregadas pelo núcleo só quando o usuário gera uma
# legenda (como o libmpv e o PDFium):
#   whisper + ggml + ggml-base + ggml-cpu-<variante> (uma por geração de CPU:
#   o ggml escolhe sozinho a melhor que o processador suporta).
#   + ggml-vulkan (Windows: placa de vídeo de qualquer marca via Vulkan; se o
#   PC não tiver driver Vulkan, a DLL simplesmente não carrega e usa-se a CPU).
# Fonte: core/third_party/whisper.cpp (cópia reduzida: backends de CPU e Vulkan).
# Requer: cmake, ninja, mingw-w64 (posix), glslc e os cabeçalhos do Vulkan
# (pacotes glslc e libvulkan-dev no Ubuntu).
# Saída: dist-extra/whisper/<alvo>/ (lida pelo tools/package.sh e pelos testes).
# Uso: tools/build_whisper.sh <pasta de trabalho> [linux|windows|todos]
set -euo pipefail
WORK=$(realpath -m "${1:?pasta de trabalho}")
WHICH=${2:-todos}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
SRC="$ROOT/core/third_party/whisper.cpp"
mkdir -p "$WORK"

COMMON=(-G Ninja -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=ON
  -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_EXAMPLES=OFF -DWHISPER_BUILD_SERVER=OFF
  -DWHISPER_SDL2=OFF -DWHISPER_CURL=OFF
  -DGGML_NATIVE=OFF -DGGML_BACKEND_DL=ON -DGGML_CPU_ALL_VARIANTS=ON -DGGML_OPENMP=OFF
  -DGGML_BUILD_TESTS=OFF -DGGML_BUILD_EXAMPLES=OFF)

if [[ $WHICH == linux || $WHICH == todos ]]; then
  B="$WORK/build-linux" OUT="$ROOT/dist-extra/whisper/linux"
  cmake -S "$SRC" -B "$B" "${COMMON[@]}" -DCMAKE_INSTALL_RPATH='$ORIGIN' -DCMAKE_BUILD_WITH_INSTALL_RPATH=ON
  cmake --build "$B" -j"$(nproc)"
  rm -rf "$OUT" && mkdir -p "$OUT"
  # (só para testes no Linux) nomes de SONAME (libggml.so.0...) e sem versão
  find "$B" -name '*.so*' \( -type f -o -type l \) -exec cp -L {} "$OUT/" \;
  rm -f "$OUT"/*.so.*.*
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
  B="$WORK/build-windows" OUT="$ROOT/dist-extra/whisper/windows"
  # runtime do GCC e pthreads embutidos: as DLLs não dependem de nada além do Windows
  LF="-static-libgcc -static-libstdc++ -Wl,--exclude-libs,ALL"
  LIBS="-Wl,-Bstatic -lwinpthread -Wl,-Bdynamic"
  # Vulkan: cabeçalhos (os mesmos em qualquer sistema) e biblioteca de
  # importação de vulkan-1.dll (o carregador que vem com o driver de vídeo),
  # gerada a partir das funções do núcleo do Vulkan 1.0–1.3
  VK="$WORK/vulkan-mingw"
  rm -rf "$VK" && mkdir -p "$VK/include" "$VK/lib"
  cp -r /usr/include/vulkan /usr/include/vk_video "$VK/include/"
  {
    echo "LIBRARY vulkan-1.dll"; echo "EXPORTS"
    awk '/^#define VK_VERSION_1_[0-3] 1/{on=1} /^#define VK_KHR_surface 1/{on=0} on && /VKAPI_ATTR .* VKAPI_CALL vk/{match($0,/VKAPI_CALL vk[A-Za-z0-9]+/); print substr($0,RSTART+11,RLENGTH-11)}' /usr/include/vulkan/vulkan_core.h | sort -u
  } > "$VK/vulkan-1.def"
  x86_64-w64-mingw32-dlltool -d "$VK/vulkan-1.def" -l "$VK/lib/libvulkan-1.a"
  rm -rf "$B"
  cmake -S "$SRC" -B "$B" "${COMMON[@]}" -DCMAKE_TOOLCHAIN_FILE="$WORK/mingw.cmake" \
    -DGGML_VULKAN=ON -DVulkan_INCLUDE_DIR="$VK/include" -DVulkan_LIBRARY="$VK/lib/libvulkan-1.a" \
    -DVulkan_GLSLC_EXECUTABLE="$(command -v glslc)" \
    -DCMAKE_SHARED_LINKER_FLAGS="$LF" -DCMAKE_MODULE_LINKER_FLAGS="$LF" \
    -DCMAKE_C_STANDARD_LIBRARIES="$LIBS" -DCMAKE_CXX_STANDARD_LIBRARIES="$LIBS"
  cmake --build "$B" -j"$(nproc)"
  rm -rf "$OUT" && mkdir -p "$OUT"
  find "$B" -name '*.dll' -type f -exec cp {} "$OUT/" \;
  mv "$OUT/libwhisper.dll" "$OUT/whisper.dll"   # ninguém importa esta: o núcleo abre pelo nome
  # pthreads do MinGW (winpthreads, licença MIT/BSD), usado pelo ggml
  cp /usr/x86_64-w64-mingw32/lib/libwinpthread-1.dll "$OUT/"
  x86_64-w64-mingw32-strip --strip-unneeded "$OUT"/*.dll
fi
# modelo de detecção de fala (Silero VAD v6.2.0 convertido para ggml, MIT; 885 KB),
# vai junto no pacote
VAD="$ROOT/dist-extra/whisper/ggml-silero-v6.2.0.bin"
[ -s "$VAD" ] || curl -fsSL -o "$VAD" https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin
cp "$SRC/LICENSE" "$ROOT/dist-extra/whisper/LICENCA-whisper.cpp.txt"
echo "whisper: $(ls "$ROOT"/dist-extra/whisper/*/ 2>/dev/null | tr '\n' ' ')"
