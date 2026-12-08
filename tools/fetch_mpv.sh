#!/usr/bin/env bash
# Baixa o motor de vídeo do FiMotion para dist-extra/mpv (usado por tools/package.sh):
#   libmpv-2.dll  — compilação de shinchiro (mpv-winbuild-cmake), x86_64 sem AVX2
#   vulkan/vulkan-1.dll — carregador do Vulkan da LunarG (reserva para PCs sem ele)
# Requer curl, 7z e unzip.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
MPV=mpv-dev-x86_64-20261108-git-55d3feb45c.7z
VK=VulkanRT-X64-1.4.328.1-Components
OUT="$ROOT/dist-extra/mpv"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
curl -fL -o "$TMP/mpv.7z" "https://sourceforge.net/projects/mpv-player-windows/files/libmpv/$MPV/download"
7z x -y -o"$TMP/mpv" "$TMP/mpv.7z" >/dev/null
curl -fL -o "$TMP/vk.zip" "https://sdk.lunarg.com/sdk/download/1.4.328.1/windows/$VK.zip"
unzip -qo "$TMP/vk.zip" -d "$TMP/vk"
mkdir -p "$OUT/vulkan"
cp "$TMP/mpv/libmpv-2.dll" "$OUT/"
cp "$TMP/vk/$VK/x64/vulkan-1.dll" "$OUT/vulkan/"
cp "$TMP/vk/$VK/VulkanRT-License.txt" "$OUT/LICENCA-Vulkan-Loader.txt"
echo "motor de vídeo em $OUT"
