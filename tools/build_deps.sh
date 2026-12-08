#!/usr/bin/env bash
# Compila as bibliotecas estáticas usadas pelo motor de compressão de PDF:
#   zlib 1.3.1 (zlib) · libjpeg-turbo 3.0.4 (BSD/IJG) · qpdf 11.10.1 (Apache-2.0)
#   HarfBuzz 15.1.0 (MIT "Old MIT") — medição/posicionamento de texto e
#   subconjunto de fontes do editor de PDF
# Saída: core/third_party/deps/<alvo>/{include,lib}, lida pelo build.rs.
# Uso: tools/build_deps.sh <pasta de trabalho> [linux|windows|todos]
set -euo pipefail
WORK=$(realpath -m "${1:?pasta de trabalho}")
WHICH=${2:-todos}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$WORK" && cd "$WORK"
[ -d zlib ] || git clone -q --depth 1 --branch v1.3.1 https://github.com/madler/zlib.git
[ -d libjpeg-turbo ] || git clone -q --depth 1 --branch 3.0.4 https://github.com/libjpeg-turbo/libjpeg-turbo.git
[ -d qpdf ] || git clone -q --depth 1 --branch v11.10.1 https://github.com/qpdf/qpdf.git
[ -d harfbuzz ] || git clone -q --depth 1 --branch 15.1.0 https://github.com/harfbuzz/harfbuzz.git

# HarfBuzz: as duas fontes "amálgama" (núcleo + subconjunto), sem FreeType/ICU/glib.
build_hb() {
  local out=$1 cxx=$2 ar=$3 B="$WORK/build-hb-$(basename "$1")"
  mkdir -p "$B" "$out/include/harfbuzz" "$out/lib" "$out/licenses"
  # harfbuzz-subset.cc já inclui todo o harfbuzz.cc
  for f in harfbuzz-subset; do
    "$cxx" -c -O2 -fPIC -std=c++17 -DHB_NO_MT -DNDEBUG -fno-exceptions -fno-rtti -fvisibility=hidden \
      -Iharfbuzz/src harfbuzz/src/$f.cc -o "$B/$f.o"
  done
  rm -f "$out/lib/libharfbuzz.a"
  "$ar" rcs "$out/lib/libharfbuzz.a" "$B/harfbuzz-subset.o"
  cp harfbuzz/src/hb*.h "$out/include/harfbuzz/"
  cp harfbuzz/COPYING "$out/licenses/harfbuzz-COPYING.txt"
}

cat > mingw.cmake <<'T'
set(CMAKE_SYSTEM_NAME Windows)
set(CMAKE_SYSTEM_PROCESSOR AMD64)
set(CMAKE_C_COMPILER x86_64-w64-mingw32-gcc-posix)
set(CMAKE_CXX_COMPILER x86_64-w64-mingw32-g++-posix)
set(CMAKE_RC_COMPILER x86_64-w64-mingw32-windres)
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
T

build() {
  local name=$1 tc=$2 out="$ROOT/core/third_party/deps/$1"
  local B="$WORK/build-$name"
  local common=(-G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_POSITION_INDEPENDENT_CODE=ON -DCMAKE_INSTALL_PREFIX="$out")
  [ -n "$tc" ] && common+=(-DCMAKE_TOOLCHAIN_FILE="$tc" -DCMAKE_FIND_ROOT_PATH="$out")
  mkdir -p "$out"

  cmake -S zlib -B "$B/zlib" "${common[@]}" -DZLIB_BUILD_EXAMPLES=OFF
  cmake --build "$B/zlib" --target zlibstatic
  mkdir -p "$out/include" "$out/lib"
  cp zlib/zlib.h "$B/zlib/zconf.h" "$out/include/"
  cp "$B/zlib"/libz*.a "$out/lib/libz.a" 2>/dev/null || cp "$B/zlib"/libzlibstatic.a "$out/lib/libz.a"

  cmake -S libjpeg-turbo -B "$B/jpeg" "${common[@]}" -DENABLE_SHARED=OFF -DENABLE_STATIC=ON \
    -DWITH_TURBOJPEG=OFF -DWITH_JAVA=OFF -DWITH_SIMD=ON -DCMAKE_INSTALL_LIBDIR=lib
  cmake --build "$B/jpeg" && cmake --install "$B/jpeg"

  PKG_CONFIG_LIBDIR=/nonexistent PKG_CONFIG_PATH= cmake -S qpdf -B "$B/qpdf" "${common[@]}" -DBUILD_SHARED_LIBS=OFF -DBUILD_STATIC_LIBS=ON \
    -DREQUIRE_CRYPTO_NATIVE=ON -DUSE_IMPLICIT_CRYPTO=OFF -DBUILD_DOC=OFF -DINSTALL_EXAMPLES=OFF \
    -DINSTALL_MANUAL=OFF -DINSTALL_CMAKE_PACKAGE=OFF -DINSTALL_PKGCONFIG=OFF -DCMAKE_INSTALL_LIBDIR=lib \
    -DZLIB_H_PATH="$out/include" -DZLIB_LIB_PATH="$out/lib/libz.a" \
    -DLIBJPEG_H_PATH="$out/include" -DLIBJPEG_LIB_PATH="$out/lib/libjpeg.a"
  cmake --build "$B/qpdf" --target libqpdf
  mkdir -p "$out/include/qpdf"
  cp qpdf/include/qpdf/*.h qpdf/include/qpdf/*.hh "$out/include/qpdf/"
  cp "$B/qpdf/include/qpdf/"*.h "$out/include/qpdf/" 2>/dev/null || true
  cp "$B/qpdf/libqpdf/libqpdf.a" "$out/lib/libqpdf.a"
  mkdir -p "$out/licenses"
  cp zlib/LICENSE "$out/licenses/zlib-LICENSE.txt"
  cp libjpeg-turbo/LICENSE.md "$out/licenses/libjpeg-turbo-LICENSE.md"
  cp qpdf/LICENSE.txt "$out/licenses/qpdf-LICENSE.txt"
  if [ -n "$tc" ]; then build_hb "$out" x86_64-w64-mingw32-g++-posix x86_64-w64-mingw32-ar
  else build_hb "$out" g++ ar; fi
  rm -rf "$out/bin" "$out/share" "$out/lib/pkgconfig" "$out/lib/cmake"
  ls -la "$out/lib"
}

case "$WHICH" in
  linux) build linux "" ;;
  windows) build windows "$WORK/mingw.cmake" ;;
  *) build linux "" && build windows "$WORK/mingw.cmake" ;;
esac
