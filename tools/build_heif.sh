#!/usr/bin/env bash
# Compila o decodificador HEIC/HEIF para Windows: libheif.dll (LGPL) com o
# libde265 (LGPL) embutido, só decodificação, sem DLLs extras.
# Uso: tools/build_heif.sh <pasta de trabalho>
# Resultado: dist-extra/heif/libheif.dll (o package.sh copia para engines\heif).
set -euo pipefail
WORK=$(realpath "${1:?pasta de trabalho}")
ROOT=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$WORK" && cd "$WORK"
[ -d libde265 ] || git clone -q --depth 1 --branch v1.0.16 https://github.com/strukturag/libde265.git
[ -d libheif ] || git clone -q --depth 1 --branch v1.20.2 https://github.com/strukturag/libheif.git
cat > mingw.cmake <<'T'
set(CMAKE_SYSTEM_NAME Windows)
set(CMAKE_SYSTEM_PROCESSOR x86_64)
set(CMAKE_C_COMPILER x86_64-w64-mingw32-gcc-posix)
set(CMAKE_CXX_COMPILER x86_64-w64-mingw32-g++-posix)
set(CMAKE_RC_COMPILER x86_64-w64-mingw32-windres)
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
T
cmake -S libde265 -B b-de265 -G Ninja -DCMAKE_TOOLCHAIN_FILE="$WORK/mingw.cmake" -DCMAKE_BUILD_TYPE=Release \
  -DBUILD_SHARED_LIBS=OFF -DENABLE_SDL=OFF -DENABLE_DECODER=OFF -DENABLE_ENCODER=OFF -DCMAKE_INSTALL_PREFIX="$WORK/prefix"
cmake --build b-de265 && cmake --install b-de265
cmake -S libheif -B b-heif -G Ninja -DCMAKE_TOOLCHAIN_FILE="$WORK/mingw.cmake" -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_CXX_FLAGS="-DLIBDE265_STATIC_BUILD" -DCMAKE_PREFIX_PATH="$WORK/prefix" -DCMAKE_FIND_ROOT_PATH="$WORK/prefix" -DBUILD_SHARED_LIBS=ON -DWITH_LIBDE265=ON -DWITH_LIBDE265_PLUGIN=OFF \
  -DWITH_X265=OFF -DWITH_AOM_DECODER=OFF -DWITH_AOM_ENCODER=OFF -DWITH_DAV1D=OFF -DWITH_RAV1E=OFF -DWITH_SvtEnc=OFF \
  -DWITH_KVAZAAR=OFF -DWITH_OpenH264_DECODER=OFF -DWITH_JPEG_DECODER=OFF -DWITH_JPEG_ENCODER=OFF -DWITH_OpenJPEG_DECODER=OFF \
  -DWITH_OpenJPEG_ENCODER=OFF -DWITH_OPENJPH_ENCODER=OFF -DWITH_FFMPEG_DECODER=OFF -DWITH_UNCOMPRESSED_CODEC=OFF \
  -DENABLE_PLUGIN_LOADING=OFF -DWITH_LIBSHARPYUV=OFF -DWITH_EXAMPLES=OFF -DWITH_GDK_PIXBUF=OFF -DBUILD_TESTING=OFF \
  -DCMAKE_SHARED_LINKER_FLAGS="-static -static-libgcc -static-libstdc++"
cmake --build b-heif
mkdir -p "$ROOT/dist-extra/heif"
cp b-heif/libheif/libheif.dll "$ROOT/dist-extra/heif/"
x86_64-w64-mingw32-strip "$ROOT/dist-extra/heif/libheif.dll"
cp libheif/COPYING "$ROOT/dist-extra/heif/LICENCA-libheif.txt"
cp libde265/COPYING "$ROOT/dist-extra/heif/LICENCA-libde265.txt"
x86_64-w64-mingw32-objdump -p "$ROOT/dist-extra/heif/libheif.dll" | grep "DLL Name"
