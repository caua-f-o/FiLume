#pragma once
#include <cstdint>
#include <vector>

struct FlImage {
  int w = 0;
  int h = 0;
  std::vector<uint8_t> px;  // RGBA8
};

namespace fl {
FlImage* new_image(int w, int h);
bool encode_jpeg(const FlImage* img, int quality, std::vector<uint8_t>& out);
}  // namespace fl
