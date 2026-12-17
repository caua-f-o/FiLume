#!/usr/bin/env bash
# Compila o motor de mídia para Windows: FFmpeg (DLLs compartilhadas) com o
# x264 e o x265 (8 e 10 bits) e os codificadores de áudio LAME (MP3), Opus e
# Vorbis embutidos. Usado pelo FiPlay (Dividir/Comprimir), pelo editor do
# FiMotion e pelo FiConverter (conversão de vídeo e áudio).
#
# Uso: tools/build_ffmpeg.sh <pasta de trabalho> [windows|linux]
#   linux: a mesma versão para os testes do núcleo neste sistema
#          (bibliotecas em <pasta>/linux/out/lib; use FILUME_FFMPEG=<essa pasta>)
# Resultado em dist-extra/ffmpeg:
#   bin/*.dll        avformat, avcodec, avutil, swscale, swresample (o package.sh copia para engines\ffmpeg)
#   include/         cabeçalhos usados para compilar o núcleo (core/src/vsplit.cpp)
#   LICENCA-*.txt
set -euo pipefail
WORK=$(realpath "${1:?pasta de trabalho}")
ROOT=$(cd "$(dirname "$0")/.." && pwd)
FFMPEG=7.1.1
X265=4.1
LAME=3.100
OPUS=1.5.2
OGG=1.3.5
VORBIS=1.3.7
# codificadores: vídeo (H.264, H.265, GIF) e áudio (AAC, MP3, Opus, Vorbis,
# FLAC, ALAC, WAV/AIFF em PCM, WMA)
ENCODERS=libx264,libx265,gif,aac,libmp3lame,libopus,libvorbis,flac,alac,wmav2,pcm_s16le,pcm_s24le,pcm_f32le,pcm_s16be,pcm_s24be
HOST=x86_64-w64-mingw32
TARGET=${2:-windows}
J=$(nproc)
mkdir -p "$WORK" && cd "$WORK"

[ -d "ffmpeg-$FFMPEG" ] || { curl -fsSL "https://ffmpeg.org/releases/ffmpeg-$FFMPEG.tar.xz" | tar -xJ; }
[ -d x264-stable ] || { curl -fsSL https://code.videolan.org/videolan/x264/-/archive/stable/x264-stable.tar.bz2 | tar -xj; }
[ -d "x265_$X265" ] || { curl -fsSL "https://download.videolan.org/videolan/x265/x265_$X265.tar.gz" | tar -xz; }
[ -d "lame-$LAME" ] || { curl -fsSL "https://downloads.sourceforge.net/project/lame/lame/$LAME/lame-$LAME.tar.gz" | tar -xz; }
[ -d "opus-$OPUS" ] || { curl -fsSL "https://downloads.xiph.org/releases/opus/opus-$OPUS.tar.gz" | tar -xz; }
[ -d "libogg-$OGG" ] || { curl -fsSL "https://downloads.xiph.org/releases/ogg/libogg-$OGG.tar.gz" | tar -xz; }
[ -d "libvorbis-$VORBIS" ] || { curl -fsSL "https://downloads.xiph.org/releases/vorbis/libvorbis-$VORBIS.tar.gz" | tar -xz; }

# bibliotecas de áudio estáticas em $1 (prefixo); $2.. = opções extras do configure (--host)
build_audio() {
  local P=$1; shift
  local B; B=$(pwd)/audio-build; mkdir -p "$B"
  if [ ! -f "$P/lib/libmp3lame.a" ]; then
    rm -rf "$B/lame" && cp -a "$SRC/lame-$LAME" "$B/lame"
    (cd "$B/lame" && ./configure "$@" --prefix="$P" --enable-static --disable-shared --disable-frontend \
       --disable-decoder --disable-gtktest --with-pic && make -j"$J" && make install)
  fi
  if [ ! -f "$P/lib/libopus.a" ]; then
    rm -rf "$B/opus" && cp -a "$SRC/opus-$OPUS" "$B/opus"
    (cd "$B/opus" && ./configure "$@" --prefix="$P" --enable-static --disable-shared --disable-doc \
       --disable-extra-programs --with-pic && make -j"$J" && make install)
  fi
  if [ ! -f "$P/lib/libogg.a" ]; then
    rm -rf "$B/ogg" && cp -a "$SRC/libogg-$OGG" "$B/ogg"
    (cd "$B/ogg" && ./configure "$@" --prefix="$P" --enable-static --disable-shared --with-pic && make -j"$J" && make install)
  fi
  if [ ! -f "$P/lib/libvorbis.a" ]; then
    rm -rf "$B/vorbis" && cp -a "$SRC/libvorbis-$VORBIS" "$B/vorbis"
    (cd "$B/vorbis" && PKG_CONFIG_LIBDIR="$P/lib/pkgconfig" ./configure "$@" --prefix="$P" --enable-static --disable-shared \
       --disable-docs --disable-examples --disable-oggtest --with-ogg="$P" --with-pic && make -j"$J" && make install)
  fi
}
SRC="$WORK"
if [ "$TARGET" = linux ]; then
  mkdir -p "$WORK/linux" && cd "$WORK/linux"
  PREFIX="$WORK/linux/prefix"
  [ -f "$PREFIX/lib/libx264.a" ] || (rm -rf x264 && cp -r "$SRC/x264-stable" x264 && cd x264 && (make distclean >/dev/null 2>&1 || true) && ./configure --prefix="$PREFIX" \
     --enable-static --disable-cli --bit-depth=all --enable-pic --disable-opencl --disable-lavf --disable-swscale \
     --disable-ffms --disable-gpac --disable-lsmash && make -j"$J" && make install)
  if [ ! -f "$PREFIX/lib/libx265.a" ]; then
    S="$SRC/x265_$X265/source"
    C=(-G Ninja -DCMAKE_BUILD_TYPE=Release -DENABLE_SHARED=OFF -DENABLE_CLI=OFF -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DCMAKE_POSITION_INDEPENDENT_CODE=ON)
    cmake -S "$S" -B b265-10 "${C[@]}" -DHIGH_BIT_DEPTH=ON -DEXPORT_C_API=OFF && cmake --build b265-10
    cp b265-10/libx265.a libx265_main10.a
    cmake -S "$S" -B b265-8 "${C[@]}" -DEXTRA_LIB="x265_main10.a" -DEXTRA_LINK_FLAGS="-L$PWD" -DLINKED_10BIT=ON && cmake --build b265-8
    printf 'CREATE libx265.a\nADDLIB b265-8/libx265.a\nADDLIB libx265_main10.a\nSAVE\nEND\n' | ar -M
    mkdir -p "$PREFIX/lib/pkgconfig" "$PREFIX/include"
    cp libx265.a "$PREFIX/lib/"; cp "$S/x265.h" b265-8/x265_config.h "$PREFIX/include/"
    printf 'prefix=%s\nName: x265\nDescription: x265\nVersion: %s\nLibs: -L%s/lib -lx265 -lstdc++ -lm -lpthread -ldl\nCflags: -I%s/include\n' "$PREFIX" "$X265" "$PREFIX" "$PREFIX" \
      | sed 's/ -lnuma//' > "$PREFIX/lib/pkgconfig/x265.pc"
  fi
  build_audio "$PREFIX"
  rm -rf ff && cp -r "$SRC/ffmpeg-$FFMPEG" ff && cd ff && rm -f build-ok && (make distclean >/dev/null 2>&1 || true)
  PKG_CONFIG_LIBDIR="$PREFIX/lib/pkgconfig" PKG_CONFIG_PATH="" ./configure --prefix="$WORK/linux/out" --pkg-config-flags=--static \
    --enable-shared --disable-static --enable-gpl --disable-programs --disable-doc --disable-avdevice --disable-avfilter \
    --disable-postproc --disable-network --disable-protocols --enable-protocol=file \
    --disable-encoders --enable-libx264 --enable-libx265 --enable-libmp3lame --enable-libopus --enable-libvorbis \
    --enable-encoder=$ENCODERS --disable-hwaccels \
    --disable-devices --disable-vaapi --disable-vdpau --disable-xlib --disable-libxcb --disable-debug \
    --extra-cflags="-I$PREFIX/include" --extra-ldflags="-L$PREFIX/lib" --extra-libs="-lstdc++ -lpthread -ldl -lm"
  make -j"$J" && make install
  ls -la "$WORK/linux/out/lib"
  exit 0
fi
PREFIX="$WORK/prefix"
mkdir -p "$PREFIX"

# ---------------------------------------------------------------- x264 (8 e 10 bits)
if [ ! -f "$PREFIX/lib/libx264.a" ]; then
  (cd x264-stable && ./configure --host=$HOST --cross-prefix=$HOST- --prefix="$PREFIX" \
     --enable-static --disable-cli --bit-depth=all --enable-pic --disable-opencl --disable-lavf --disable-swscale \
     --disable-ffms --disable-gpac --disable-lsmash && make -j"$J" && make install)
fi

# ---------------------------------------------------------------- x265 (8 bits + 10 bits na mesma biblioteca)
cat > mingw.cmake <<T
set(CMAKE_SYSTEM_NAME Windows)
set(CMAKE_SYSTEM_PROCESSOR x86_64)
set(CMAKE_C_COMPILER $HOST-gcc-posix)
set(CMAKE_CXX_COMPILER $HOST-g++-posix)
set(CMAKE_RC_COMPILER $HOST-windres)
set(CMAKE_ASM_NASM_COMPILER nasm)
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
T
if [ ! -f "$PREFIX/lib/libx265.a" ]; then
  S="$WORK/x265_$X265/source"
  COMMON=(-G Ninja -DCMAKE_TOOLCHAIN_FILE="$WORK/mingw.cmake" -DCMAKE_BUILD_TYPE=Release -DENABLE_SHARED=OFF -DENABLE_CLI=OFF
          -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DENABLE_HDR10_PLUS=ON)
  cmake -S "$S" -B b265-10 "${COMMON[@]}" -DHIGH_BIT_DEPTH=ON -DEXPORT_C_API=OFF
  cmake --build b265-10
  cp b265-10/libx265.a libx265_main10.a
  cmake -S "$S" -B b265-8 "${COMMON[@]}" -DEXTRA_LIB="x265_main10.a" -DEXTRA_LINK_FLAGS="-L$WORK" -DLINKED_10BIT=ON \
        -DCMAKE_INSTALL_PREFIX="$PREFIX"
  cmake --build b265-8
  # junta as duas bibliotecas numa só
  printf 'CREATE libx265.a\nADDLIB b265-8/libx265.a\nADDLIB libx265_main10.a\nSAVE\nEND\n' | $HOST-ar -M
  mkdir -p "$PREFIX/lib/pkgconfig" "$PREFIX/include"
  cp libx265.a "$PREFIX/lib/"
  cp "$S/x265.h" b265-8/x265_config.h "$PREFIX/include/"
  cat > "$PREFIX/lib/pkgconfig/x265.pc" <<T
prefix=$PREFIX
libdir=\${prefix}/lib
includedir=\${prefix}/include
Name: x265
Description: H.265/HEVC video encoder
Version: $X265
Libs: -L\${libdir} -lx265
Libs.private: -lstdc++ -lgcc -lgcc_eh -l:libwinpthread.a
Cflags: -I\${includedir}
T
fi

# ---------------------------------------------------------------- áudio (LAME, Opus, Ogg/Vorbis)
build_audio "$PREFIX" --host=$HOST

# ---------------------------------------------------------------- FFmpeg
cd "ffmpeg-$FFMPEG"
if [ ! -f build-ok ]; then
  PKG_CONFIG_LIBDIR="$PREFIX/lib/pkgconfig" PKG_CONFIG_PATH="" ./configure \
    --prefix="$WORK/ffmpeg-out" --target-os=mingw32 --arch=x86_64 --cross-prefix=$HOST- --pkg-config=pkg-config --pkg-config-flags=--static \
    --enable-shared --disable-static --enable-gpl \
    --disable-programs --disable-doc --disable-avdevice --disable-avfilter --disable-postproc \
    --disable-network --disable-protocols --enable-protocol=file \
    --disable-encoders --enable-libx264 --enable-libx265 --enable-libmp3lame --enable-libopus --enable-libvorbis \
    --enable-encoder=$ENCODERS \
    --disable-hwaccels --disable-devices --disable-debug --enable-w32threads \
    --extra-cflags="-I$PREFIX/include" --extra-ldflags="-L$PREFIX/lib -static-libgcc -static-libstdc++" \
    --extra-libs="-static -lstdc++ -l:libwinpthread.a"
  make -j"$J"
  make install
  touch build-ok
fi
cd "$WORK"

OUT="$ROOT/dist-extra/ffmpeg"
rm -rf "$OUT"
mkdir -p "$OUT/bin"
for l in avformat avcodec avutil swscale swresample; do cp "$WORK"/ffmpeg-out/bin/$l-*.dll "$OUT/bin/"; done
$HOST-strip "$OUT"/bin/*.dll
cp -r "$WORK/ffmpeg-out/include" "$OUT/include"
cp "ffmpeg-$FFMPEG/COPYING.GPLv2" "$OUT/LICENCA-FFmpeg.txt"
cp x264-stable/COPYING "$OUT/LICENCA-x264.txt"
cp "x265_$X265/COPYING" "$OUT/LICENCA-x265.txt"
cp "lame-$LAME/COPYING" "$OUT/LICENCA-LAME.txt"
cp "opus-$OPUS/COPYING" "$OUT/LICENCA-Opus.txt"
cp "libogg-$OGG/COPYING" "$OUT/LICENCA-Ogg.txt"
cp "libvorbis-$VORBIS/COPYING" "$OUT/LICENCA-Vorbis.txt"
for d in "$OUT"/bin/*.dll; do echo "$(basename "$d"): $($HOST-objdump -p "$d" | grep "DLL Name" | awk '{print $3}' | tr '\n' ' ')"; done
du -sh "$OUT/bin"
