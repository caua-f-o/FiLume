// Imagens RGBA: decodificação (stb_image + WIC no Windows), operações e gravação.
#include <algorithm>
#include <cmath>

#include "common.hpp"
#include "filume_core.h"
#include "image_internal.hpp"

#define STB_IMAGE_IMPLEMENTATION
#define STBI_NO_HDR
#define STBI_NO_PIC
#define STBI_NO_PNM
#include "stb_image.h"
#define STB_IMAGE_WRITE_IMPLEMENTATION
#include "stb_image_write.h"

#ifdef _WIN32
#include <wincodec.h>
#else
#include <dlfcn.h>
#endif
#include <cstdlib>
#include <cstring>
#include <mutex>

namespace fl {

FlImage* new_image(int w, int h) {
  if (w <= 0 || h <= 0 || (int64_t)w * h > (int64_t)400 * 1000 * 1000) {
    set_error("Dimensões de imagem inválidas");
    return nullptr;
  }
  auto* img = new (std::nothrow) FlImage;
  if (!img) return nullptr;
  img->w = w;
  img->h = h;
  try {
    img->px.assign((size_t)w * h * 4, 255);
  } catch (...) {
    delete img;
    set_error("Memória insuficiente para a imagem");
    return nullptr;
  }
  return img;
}

#ifdef _WIN32
namespace {
struct ComInit {
  bool ok;
  ComInit() { ok = SUCCEEDED(CoInitializeEx(nullptr, COINIT_MULTITHREADED)) || true; }
};

template <class T>
struct ComPtr {
  T* p = nullptr;
  ~ComPtr() {
    if (p) p->Release();
  }
  T** operator&() { return &p; }
  T* operator->() { return p; }
};

IWICImagingFactory* wic_factory() {
  static thread_local ComInit init;
  IWICImagingFactory* f = nullptr;
  CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&f));
  return f;
}
}  // namespace

int wic_frame_count(const std::string& path) {
  IWICImagingFactory* f = wic_factory();
  if (!f) return 0;
  ComPtr<IWICBitmapDecoder> dec;
  UINT n = 0;
  if (SUCCEEDED(f->CreateDecoderFromFilename(widen(path).c_str(), nullptr, GENERIC_READ,
                                             WICDecodeMetadataCacheOnDemand, &dec)))
    dec->GetFrameCount(&n);
  f->Release();
  return (int)n;
}

FlImage* wic_load(const std::string& path, int frame) {
  IWICImagingFactory* f = wic_factory();
  if (!f) {
    set_error("WIC indisponível");
    return nullptr;
  }
  FlImage* result = nullptr;
  ComPtr<IWICBitmapDecoder> dec;
  ComPtr<IWICBitmapFrameDecode> fr;
  ComPtr<IWICBitmapSource> conv;
  UINT w = 0, h = 0;
  if (SUCCEEDED(f->CreateDecoderFromFilename(widen(path).c_str(), nullptr, GENERIC_READ,
                                             WICDecodeMetadataCacheOnDemand, &dec)) &&
      SUCCEEDED(dec->GetFrame((UINT)frame, &fr)) &&
      SUCCEEDED(WICConvertBitmapSource(GUID_WICPixelFormat32bppRGBA, fr.p, &conv)) &&
      SUCCEEDED(conv->GetSize(&w, &h))) {
    result = new_image((int)w, (int)h);
    if (result && FAILED(conv->CopyPixels(nullptr, w * 4, (UINT)result->px.size(), result->px.data()))) {
      delete result;
      result = nullptr;
    }
  }
  f->Release();
  if (!result) set_error("Formato de imagem não suportado: " + file_name_of(path));
  return result;
}
#endif

}  // namespace fl


// ------------------------------------------------------------ HEIC / HEIF / AVIF
// Decodificador libheif (LGPL) carregado em tempo de execução, se presente:
// engines\heif\libheif.dll ao lado do app (Windows) ou libheif.so.1 do sistema.
// Sem ele, o Windows ainda tenta via WIC (extensões HEIF/HEVC da Microsoft Store).
namespace {

struct HeifError {
  int code;
  int subcode;
  const char* message;
};
struct HeifApi {
  HeifError (*init)(void*) = nullptr;
  void* (*context_alloc)() = nullptr;
  void (*context_free)(void*) = nullptr;
  HeifError (*read_memory)(void*, const void*, size_t, const void*) = nullptr;
  HeifError (*primary_handle)(void*, void**) = nullptr;
  void (*handle_release)(const void*) = nullptr;
  HeifError (*decode)(const void*, void**, int, int, const void*) = nullptr;
  const uint8_t* (*plane)(const void*, int, int*) = nullptr;
  int (*width)(const void*, int) = nullptr;
  int (*height)(const void*, int) = nullptr;
  void (*image_release)(const void*) = nullptr;
};
HeifApi g_heif;
bool g_heif_ready = false;
std::once_flag g_heif_once;

void* heif_open(const std::string& path) {
#ifdef _WIN32
  std::wstring w = fl::widen(path);
  return (void*)LoadLibraryExW(w.c_str(), nullptr, LOAD_WITH_ALTERED_SEARCH_PATH);
#else
  return dlopen(path.c_str(), RTLD_NOW | RTLD_LOCAL);
#endif
}
void* heif_sym(void* lib, const char* name) {
#ifdef _WIN32
  return (void*)GetProcAddress((HMODULE)lib, name);
#else
  return dlsym(lib, name);
#endif
}

void heif_load() {
  std::vector<std::string> c;
  if (const char* env = std::getenv("FILUME_HEIF")) c.emplace_back(env);
  std::string d = fl::exe_dir();
#ifdef _WIN32
  c.push_back(fl::join(d, "engines\\heif\\libheif.dll"));
  c.push_back(fl::join(d, "libheif.dll"));
#else
  c.push_back(fl::join(d, "libheif.so"));
  c.push_back("libheif.so.1");  // biblioteca do sistema
#endif
  for (const auto& path : c) {
    void* lib = heif_open(path);
    if (!lib) continue;
    HeifApi a;
#define H(field, name) a.field = reinterpret_cast<decltype(a.field)>(heif_sym(lib, name))
    H(init, "heif_init");
    H(context_alloc, "heif_context_alloc");
    H(context_free, "heif_context_free");
    H(read_memory, "heif_context_read_from_memory_without_copy");
    H(primary_handle, "heif_context_get_primary_image_handle");
    H(handle_release, "heif_image_handle_release");
    H(decode, "heif_decode_image");
    H(plane, "heif_image_get_plane_readonly");
    H(width, "heif_image_get_width");
    H(height, "heif_image_get_height");
    H(image_release, "heif_image_release");
#undef H
    if (a.context_alloc && a.context_free && a.read_memory && a.primary_handle && a.handle_release && a.decode &&
        a.plane && a.width && a.height && a.image_release) {
      if (a.init) a.init(nullptr);
      g_heif = a;
      g_heif_ready = true;
      return;
    }
  }
}

}  // namespace

namespace fl {

bool is_heif(const std::vector<uint8_t>& b) {
  if (b.size() < 12 || std::memcmp(b.data() + 4, "ftyp", 4) != 0) return false;
  std::string brand(reinterpret_cast<const char*>(b.data()) + 8, 4);
  for (const char* k : {"heic", "heix", "hevc", "hevx", "heim", "heis", "mif1", "msf1", "avif", "avis"})
    if (brand == k) return true;
  return false;
}

bool heif_available() {
  std::call_once(g_heif_once, heif_load);
  return g_heif_ready;
}

FlImage* heif_decode(const std::vector<uint8_t>& data) {
  if (!heif_available()) return nullptr;
  const HeifApi& A = g_heif;
  void* ctx = A.context_alloc();
  if (!ctx) return nullptr;
  FlImage* out = nullptr;
  void* handle = nullptr;
  HeifError e = A.read_memory(ctx, data.data(), data.size(), nullptr);
  if (e.code == 0) e = A.primary_handle(ctx, &handle);
  if (e.code == 0 && handle) {
    void* img = nullptr;
    // RGB entrelaçado com alfa; rotação/espelho do arquivo já aplicados (padrão da libheif)
    e = A.decode(handle, &img, /*heif_colorspace_RGB*/ 1, /*heif_chroma_interleaved_RGBA*/ 11, nullptr);
    if (e.code == 0 && img) {
      int stride = 0;
      const uint8_t* px = A.plane(img, /*heif_channel_interleaved*/ 10, &stride);
      int w = A.width(img, 10), h = A.height(img, 10);
      if (px && w > 0 && h > 0 && stride >= w * 4) {
        out = new_image(w, h);
        if (out)
          for (int y = 0; y < h; ++y) std::memcpy(&out->px[(size_t)y * w * 4], px + (size_t)y * stride, (size_t)w * 4);
      }
      A.image_release(img);
    }
    A.handle_release(handle);
  }
  if (!out && e.code != 0 && e.message) set_error(std::string("HEIF: ") + e.message);
  A.context_free(ctx);
  return out;
}

}  // namespace fl

namespace {

FlImage* from_stb(unsigned char* data, int w, int h) {
  if (!data) return nullptr;
  FlImage* img = fl::new_image(w, h);
  if (img) std::memcpy(img->px.data(), data, img->px.size());
  stbi_image_free(data);
  return img;
}

inline uint8_t clamp8(float v) { return (uint8_t)std::min(255.f, std::max(0.f, v + 0.5f)); }

void write_cb(void* ctx, void* data, int size) {
  auto* v = static_cast<std::vector<uint8_t>*>(ctx);
  auto* b = static_cast<uint8_t*>(data);
  v->insert(v->end(), b, b + size);
}

// Compõe sobre fundo branco (JPEG e PDF não têm alfa útil aqui).
std::vector<uint8_t> rgb_on_white(const FlImage* img) {
  std::vector<uint8_t> rgb((size_t)img->w * img->h * 3);
  for (size_t i = 0, n = (size_t)img->w * img->h; i < n; ++i) {
    const uint8_t* s = &img->px[i * 4];
    float a = s[3] / 255.f;
    for (int c = 0; c < 3; ++c) rgb[i * 3 + c] = clamp8(s[c] * a + 255.f * (1 - a));
  }
  return rgb;
}

}  // namespace

namespace fl {
bool encode_jpeg(const FlImage* img, int quality, std::vector<uint8_t>& out) {
  out.clear();
  auto rgb = rgb_on_white(img);
  return stbi_write_jpg_to_func(write_cb, &out, img->w, img->h, 3, rgb.data(), std::clamp(quality, 1, 100)) != 0;
}
bool png_encode(int w, int h, const uint8_t* rgba, std::vector<uint8_t>& out) {
  out.clear();
  return w > 0 && h > 0 && stbi_write_png_to_func(write_cb, &out, w, h, 4, rgba, w * 4) != 0;
}
}  // namespace fl

extern "C" {

FlImage* fl_image_load_memory(const uint8_t* data, size_t len) {
  if (!data || len == 0 || len > INT32_MAX) return nullptr;
  int w, h, c;
  unsigned char* px = stbi_load_from_memory(data, (int)len, &w, &h, &c, 4);
  if (!px) {
    fl::set_error(std::string("Imagem inválida: ") + stbi_failure_reason());
    return nullptr;
  }
  return from_stb(px, w, h);
}

FlImage* fl_image_load(const char* path) {
  if (!path) return nullptr;
  std::vector<uint8_t> data;
  if (!fl::read_file(path, data)) return nullptr;
  int w, h, c;
  unsigned char* px = stbi_load_from_memory(data.data(), (int)data.size(), &w, &h, &c, 4);
  if (px) return from_stb(px, w, h);
  const bool heif = fl::is_heif(data);
  if (heif) {
    if (FlImage* img = fl::heif_decode(data)) return img;
  }
#ifdef _WIN32
  // TIFF, WEBP, HEIC, ICO... via Windows Imaging Component.
  if (FlImage* img = fl::wic_load(path, 0)) return img;
#endif
  if (heif)
    fl::set_error("Não foi possível abrir a foto HEIC/HEIF " + fl::file_name_of(path) +
                  ". Coloque o decodificador em engines\\heif ou instale, na Microsoft Store, as "
                  "\"Extensões de Imagem HEIF\" e \"Extensões de Vídeo HEVC\".");
  else
    fl::set_error("Formato de imagem não suportado: " + fl::file_name_of(path));
  return nullptr;
}

int32_t fl_image_frame_count(const char* path) {
  if (!path) return 0;
#ifdef _WIN32
  int n = fl::wic_frame_count(path);
  if (n > 0) return n;
#endif
  return 1;
}

FlImage* fl_image_load_frame(const char* path, int32_t frame) {
  if (frame <= 0) return fl_image_load(path);
#ifdef _WIN32
  return fl::wic_load(path, frame);
#else
  return nullptr;
#endif
}

FlImage* fl_image_from_rgba(int32_t w, int32_t h, const uint8_t* rgba) {
  FlImage* img = fl::new_image(w, h);
  if (img && rgba) std::memcpy(img->px.data(), rgba, img->px.size());
  return img;
}

FlImage* fl_image_clone(const FlImage* img) {
  if (!img) return nullptr;
  return new (std::nothrow) FlImage(*img);
}

void fl_image_free(FlImage* img) { delete img; }
int32_t fl_image_width(const FlImage* img) { return img ? img->w : 0; }
int32_t fl_image_height(const FlImage* img) { return img ? img->h : 0; }
const uint8_t* fl_image_pixels(const FlImage* img) { return img ? img->px.data() : nullptr; }

FlImage* fl_image_rotate(const FlImage* img, int32_t q) {
  if (!img) return nullptr;
  q = ((q % 4) + 4) % 4;
  if (q == 0) return fl_image_clone(img);
  int w = img->w, h = img->h;
  int nw = (q % 2) ? h : w, nh = (q % 2) ? w : h;
  FlImage* out = fl::new_image(nw, nh);
  if (!out) return nullptr;
  const uint32_t* s = reinterpret_cast<const uint32_t*>(img->px.data());
  uint32_t* d = reinterpret_cast<uint32_t*>(out->px.data());
  for (int y = 0; y < h; ++y)
    for (int x = 0; x < w; ++x) {
      int dx, dy;
      if (q == 1) {
        dx = h - 1 - y;
        dy = x;
      } else if (q == 2) {
        dx = w - 1 - x;
        dy = h - 1 - y;
      } else {
        dx = y;
        dy = w - 1 - x;
      }
      d[(size_t)dy * nw + dx] = s[(size_t)y * w + x];
    }
  return out;
}

FlImage* fl_image_flip(const FlImage* img, int32_t horizontal) {
  if (!img) return nullptr;
  FlImage* out = fl::new_image(img->w, img->h);
  if (!out) return nullptr;
  const uint32_t* s = reinterpret_cast<const uint32_t*>(img->px.data());
  uint32_t* d = reinterpret_cast<uint32_t*>(out->px.data());
  for (int y = 0; y < img->h; ++y)
    for (int x = 0; x < img->w; ++x) {
      int sx = horizontal ? img->w - 1 - x : x;
      int sy = horizontal ? y : img->h - 1 - y;
      d[(size_t)y * img->w + x] = s[(size_t)sy * img->w + sx];
    }
  return out;
}

// Redução com média de área (boa qualidade para miniaturas).
FlImage* fl_image_resize_fit(const FlImage* img, int32_t max_w, int32_t max_h) {
  if (!img || max_w <= 0 || max_h <= 0) return nullptr;
  double scale = std::min((double)max_w / img->w, (double)max_h / img->h);
  int nw = std::max(1, (int)std::lround(img->w * scale));
  int nh = std::max(1, (int)std::lround(img->h * scale));
  FlImage* out = fl::new_image(nw, nh);
  if (!out) return nullptr;
  double sx = (double)img->w / nw, sy = (double)img->h / nh;
  for (int y = 0; y < nh; ++y) {
    double y0 = y * sy, y1 = y0 + sy;
    for (int x = 0; x < nw; ++x) {
      double x0 = x * sx, x1 = x0 + sx;
      if (scale >= 1.0) {  // ampliação: vizinho bilinear simples
        double fx = std::min(img->w - 1.0, (x + 0.5) * sx - 0.5), fy = std::min(img->h - 1.0, (y + 0.5) * sy - 0.5);
        fx = std::max(0.0, fx);
        fy = std::max(0.0, fy);
        int ix = (int)fx, iy = (int)fy;
        int ix1 = std::min(ix + 1, img->w - 1), iy1 = std::min(iy + 1, img->h - 1);
        double ax = fx - ix, ay = fy - iy;
        for (int c = 0; c < 4; ++c) {
          auto P = [&](int px, int py) { return (double)img->px[((size_t)py * img->w + px) * 4 + c]; };
          double v = P(ix, iy) * (1 - ax) * (1 - ay) + P(ix1, iy) * ax * (1 - ay) + P(ix, iy1) * (1 - ax) * ay +
                     P(ix1, iy1) * ax * ay;
          out->px[((size_t)y * nw + x) * 4 + c] = clamp8((float)v);
        }
        continue;
      }
      double acc[4] = {0, 0, 0, 0}, wsum = 0;
      for (int yy = (int)y0; yy < std::min((int)std::ceil(y1), img->h); ++yy) {
        double wy = std::min(y1, yy + 1.0) - std::max(y0, (double)yy);
        for (int xx = (int)x0; xx < std::min((int)std::ceil(x1), img->w); ++xx) {
          double wx = std::min(x1, xx + 1.0) - std::max(x0, (double)xx);
          double wgt = wx * wy;
          const uint8_t* p = &img->px[((size_t)yy * img->w + xx) * 4];
          for (int c = 0; c < 4; ++c) acc[c] += p[c] * wgt;
          wsum += wgt;
        }
      }
      for (int c = 0; c < 4; ++c) out->px[((size_t)y * nw + x) * 4 + c] = clamp8((float)(acc[c] / wsum));
    }
  }
  return out;
}

FlImage* fl_image_crop(const FlImage* img, int32_t x, int32_t y, int32_t w, int32_t h) {
  if (!img) return nullptr;
  x = std::clamp(x, 0, img->w - 1);
  y = std::clamp(y, 0, img->h - 1);
  w = std::clamp(w, 1, img->w - x);
  h = std::clamp(h, 1, img->h - y);
  FlImage* out = fl::new_image(w, h);
  if (!out) return nullptr;
  for (int row = 0; row < h; ++row)
    std::memcpy(&out->px[(size_t)row * w * 4], &img->px[((size_t)(y + row) * img->w + x) * 4], (size_t)w * 4);
  return out;
}

FlImage* fl_image_adjust(const FlImage* img, float brightness, float contrast) {
  if (!img) return nullptr;
  FlImage* out = fl_image_clone(img);
  if (!out) return nullptr;
  float b = std::clamp(brightness, -100.f, 100.f) * 2.55f;
  float c = std::clamp(contrast, -100.f, 100.f) * 2.55f;
  float f = (259.f * (c + 255.f)) / (255.f * (259.f - c));
  uint8_t lut[256];
  for (int i = 0; i < 256; ++i) lut[i] = clamp8(f * (i - 128.f) + 128.f + b);
  for (size_t i = 0; i < out->px.size(); i += 4)
    for (int k = 0; k < 3; ++k) out->px[i + k] = lut[out->px[i + k]];
  return out;
}

FlImage* fl_image_grayscale(const FlImage* img) {
  if (!img) return nullptr;
  FlImage* out = fl_image_clone(img);
  if (!out) return nullptr;
  for (size_t i = 0; i < out->px.size(); i += 4) {
    uint8_t g = clamp8(0.2126f * out->px[i] + 0.7152f * out->px[i + 1] + 0.0722f * out->px[i + 2]);
    out->px[i] = out->px[i + 1] = out->px[i + 2] = g;
  }
  return out;
}

FlImage* fl_image_threshold(const FlImage* img, int32_t t) {
  if (!img) return nullptr;
  FlImage* out = fl_image_clone(img);
  if (!out) return nullptr;
  for (size_t i = 0; i < out->px.size(); i += 4) {
    float g = 0.2126f * out->px[i] + 0.7152f * out->px[i + 1] + 0.0722f * out->px[i + 2];
    uint8_t v = g >= t ? 255 : 0;
    out->px[i] = out->px[i + 1] = out->px[i + 2] = v;
  }
  return out;
}

FlImage* fl_image_invert(const FlImage* img) {
  if (!img) return nullptr;
  FlImage* out = fl_image_clone(img);
  if (!out) return nullptr;
  for (size_t i = 0; i < out->px.size(); i += 4)
    for (int k = 0; k < 3; ++k) out->px[i + k] = 255 - out->px[i + k];
  return out;
}

FlImage* fl_image_sharpen(const FlImage* img, float amount) {
  if (!img) return nullptr;
  FlImage* out = fl_image_clone(img);
  if (!out) return nullptr;
  float a = std::clamp(amount, 0.f, 5.f);
  int w = img->w, h = img->h;
  for (int y = 1; y < h - 1; ++y)
    for (int x = 1; x < w - 1; ++x)
      for (int c = 0; c < 3; ++c) {
        auto P = [&](int px, int py) { return (float)img->px[((size_t)py * w + px) * 4 + c]; };
        float center = P(x, y);
        float blur = (P(x - 1, y) + P(x + 1, y) + P(x, y - 1) + P(x, y + 1)) * 0.25f;
        out->px[((size_t)y * w + x) * 4 + c] = clamp8(center + a * (center - blur));
      }
  return out;
}

static int encode_any(const FlImage* img, int32_t format, int32_t quality, std::vector<uint8_t>& buf) {
  int ok = 0;
  switch (format) {
    case FL_FMT_JPEG:
      ok = fl::encode_jpeg(img, quality <= 0 ? 90 : quality, buf);
      break;
    case FL_FMT_BMP:
      ok = stbi_write_bmp_to_func(write_cb, &buf, img->w, img->h, 4, img->px.data());
      break;
    default:
      ok = stbi_write_png_to_func(write_cb, &buf, img->w, img->h, 4, img->px.data(), img->w * 4);
  }
  return ok;
}

uint8_t* fl_image_encode(const FlImage* img, int32_t format, int32_t quality, size_t* len) {
  if (len) *len = 0;
  if (!img) return nullptr;
  std::vector<uint8_t> buf;
  if (!encode_any(img, format, quality, buf) || buf.empty()) {
    fl::set_error("Falha ao codificar a imagem");
    return nullptr;
  }
  auto* out = static_cast<uint8_t*>(std::malloc(buf.size()));
  if (!out) return nullptr;
  std::memcpy(out, buf.data(), buf.size());
  if (len) *len = buf.size();
  return out;
}

int fl_image_save(const FlImage* img, const char* path, int32_t format, int32_t quality) {
  if (!img || !path) return -1;
  std::vector<uint8_t> buf;
  int ok = encode_any(img, format, quality, buf);
  if (!ok) {
    fl::set_error("Falha ao codificar a imagem");
    return -2;
  }
  return fl::write_file(path, buf.data(), buf.size()) ? 0 : -3;
}

}  // extern "C"
