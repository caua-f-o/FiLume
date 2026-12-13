// Codificadores de imagem do núcleo (implementados em compress.cpp).
#pragma once
#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

namespace fl::codec {
// zlib (FlateDecode), nível 9.
bool deflate(const uint8_t* data, size_t n, std::string& out);
// JPEG (DCTDecode) de pixels intercalados com 1 (cinza), 3 (RGB) ou 4 (CMYK) canais.
bool jpeg(const uint8_t* px, int w, int h, int ch, int quality, std::string& out);
// Decodifica JPEG em pixels intercalados (1 cinza, 3 RGB, 4 CMYK).
bool jpeg_decode(const uint8_t* data, size_t n, std::vector<uint8_t>& px, int& w, int& h, int& ch);
// CCITT G4 (/K -1); `black`: 1 byte por pixel, 1 = preto.
std::string ccitt(const std::vector<uint8_t>& black, int w, int h);
}  // namespace fl::codec
