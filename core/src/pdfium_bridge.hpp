// Serviços da pdfium usados por outros módulos do núcleo (pdf.cpp).
#pragma once
#include <cstdint>
#include <string>
#include <vector>

namespace fl {
struct RawBitmap {
  int w = 0, h = 0, ch = 0;  // ch: 1 cinza ou 3 RGB, 8 bits
  std::vector<uint8_t> px;
};
// Decodifica as imagens da página `page_index` cujo fluxo bruto é igual a cada
// item de `raws` (out[k] fica vazio se não encontrar). false = pdfium indisponível.
bool pdfium_decode_images(const std::string& path, const char* password, int page_index,
                          const std::vector<std::string>& raws, std::vector<RawBitmap>& out);
// O mesmo, com o PDF já em memória.
bool pdfium_decode_images_mem(const std::vector<uint8_t>& pdf, const char* password, int page_index,
                              const std::vector<std::string>& raws, std::vector<RawBitmap>& out);
}  // namespace fl
