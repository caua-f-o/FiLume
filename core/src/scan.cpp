// Digitalização direta (sem o NAPS2.Console): pipeline de páginas + scanner de teste.
//
// Inspirado no NAPS2 (GPL-2.0+, github.com/cyanfish/naps2): cada página que sai
// do scanner é processada e guardada já comprimida. Diferenças, para ser mais
// rápido que ele:
//  * o driver só copia os bytes e devolve o controle; decodificar, endireitar e
//    comprimir acontece em outras threads enquanto o scanner puxa a próxima folha
//    (no NAPS2 isso roda dentro do callback, em série);
//  * JPEG vindo do scanner vai direto para o PDF quando a página não precisa de
//    ajuste (nenhuma recompressão; o NAPS2 decodifica e grava de novo);
//  * P&B vira CCITT G4 (bem menor que o PNG de 1 bit do NAPS2);
//  * cor e cinza com jpegli (naps2_jpeg.dll do pacote do NAPS2) se existir,
//    senão libjpeg-turbo.
// Cada página vira um PDF de uma página: o FiPDF a abre como qualquer PDF e, ao
// salvar, copia o conteúdo sem recomprimir.
#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstdio>
#include <cstring>
#include <deque>
#include <map>
#include <mutex>
#include <thread>

#include "codec.hpp"
#include "common.hpp"
#include "image_internal.hpp"
#include "scan.hpp"

namespace fl::scan {

int fail(int code, const std::string& msg) {
  fl::set_error(msg);
  return code;
}

PaperSize paper_size(const std::string& n) {
  std::string s = fl::lower(n);
  if (s == "a3") return {11693, 16535};
  if (s == "a5") return {5827, 8268};
  if (s == "b5") return {6929, 9843};
  if (s == "letter" || s == "carta") return {8500, 11000};
  if (s == "legal" || s == "oficio" || s == "ofício") return {8500, 14000};
  if (s == "max" || s == "auto") return {0, 0};
  return {8268, 11693};  // A4
}

namespace {

// ------------------------------------------------------------------ formatos

enum class Fmt { Unknown, Jpeg, Bmp, Png, Tiff };

Fmt sniff(const std::string& b) {
  if (b.size() >= 3 && (uint8_t)b[0] == 0xFF && (uint8_t)b[1] == 0xD8) return Fmt::Jpeg;
  if (b.size() >= 2 && b[0] == 'B' && b[1] == 'M') return Fmt::Bmp;
  if (b.size() >= 4 && (uint8_t)b[0] == 0x89 && b[1] == 'P') return Fmt::Png;
  if (b.size() >= 4 && ((b[0] == 'I' && b[1] == 'I' && b[2] == 42) || (b[0] == 'M' && b[1] == 'M' && b[3] == 42)))
    return Fmt::Tiff;
  return Fmt::Unknown;
}

struct JpegInfo {
  int w = 0, h = 0, comps = 0;
  double dpi = 0;
  bool adobe = false;
};

// Lê só os marcadores (SOF, JFIF, Adobe) sem decodificar.
bool jpeg_info(const std::string& b, JpegInfo& j) {
  const uint8_t* p = (const uint8_t*)b.data();
  size_t n = b.size(), i = 2;
  while (i + 4 <= n) {
    if (p[i] != 0xFF) return false;
    uint8_t m = p[i + 1];
    if (m == 0xFF) {
      ++i;
      continue;
    }
    if (m == 0xD8 || (m >= 0xD0 && m <= 0xD7)) {
      i += 2;
      continue;
    }
    size_t len = ((size_t)p[i + 2] << 8) | p[i + 3];
    if (len < 2 || i + 2 + len > n) return false;
    const uint8_t* s = p + i + 4;
    if (m == 0xE0 && len >= 14 && !memcmp(s, "JFIF", 5)) {
      int unit = s[7], xd = (s[8] << 8) | s[9];
      if (unit == 1 && xd > 0) j.dpi = xd;
      if (unit == 2 && xd > 0) j.dpi = xd * 2.54;
    } else if (m == 0xEE && len >= 7 && !memcmp(s, "Adobe", 5)) {
      j.adobe = true;
    } else if ((m >= 0xC0 && m <= 0xC3) || (m >= 0xC5 && m <= 0xC7) || (m >= 0xC9 && m <= 0xCB) ||
               (m >= 0xCD && m <= 0xCF)) {
      if (len < 8) return false;
      j.h = (s[1] << 8) | s[2];
      j.w = (s[3] << 8) | s[4];
      j.comps = s[5];
      return j.w > 0 && j.h > 0 && (m <= 0xC2);  // baseline/estendido/progressivo (Huffman)
    } else if (m == 0xDA) {
      return false;
    }
    i += 2 + len;
  }
  return false;
}

uint32_t rd32(const uint8_t* p) { return p[0] | (p[1] << 8) | (p[2] << 16) | ((uint32_t)p[3] << 24); }
uint16_t rd16(const uint8_t* p) { return (uint16_t)(p[0] | (p[1] << 8)); }

// BMP sem compressão (1, 4, 8, 24, 32 bits; de cima para baixo ou ao contrário),
// que é o que o WIA entrega. Mais rápido que o caminho genérico e cobre o 1 bit.
FlImage* bmp_decode(const std::string& b, double& dpi) {
  const uint8_t* p = (const uint8_t*)b.data();
  if (b.size() < 54) return nullptr;
  uint32_t off = rd32(p + 10), hsz = rd32(p + 14);
  if (hsz < 40 || 14 + hsz > b.size()) return nullptr;
  int32_t w = (int32_t)rd32(p + 18), h = (int32_t)rd32(p + 22);
  uint16_t bpp = rd16(p + 28);
  uint32_t comp = rd32(p + 30), ppm = rd32(p + 38), ncol = rd32(p + 46);
  if (comp != 0 && !(comp == 3 && bpp == 32)) return nullptr;
  bool top_down = h < 0;
  if (h < 0) h = -h;
  if (w <= 0 || h <= 0 || (int64_t)w * h > 200LL * 1000 * 1000) return nullptr;
  if (ppm > 0) dpi = ppm * 0.0254;
  uint8_t pal[256][4] = {};
  if (bpp <= 8) {
    uint32_t count = ncol ? std::min<uint32_t>(ncol, 256) : (1u << bpp);
    const uint8_t* pp = p + 14 + hsz;
    for (uint32_t k = 0; k < count && pp + 4 * k + 3 < p + b.size(); ++k) {
      pal[k][0] = pp[4 * k + 2];
      pal[k][1] = pp[4 * k + 1];
      pal[k][2] = pp[4 * k];
    }
    if (ncol == 0 && bpp == 8 && count == 256 && off <= 14 + hsz) {
      for (int k = 0; k < 256; ++k) pal[k][0] = pal[k][1] = pal[k][2] = (uint8_t)k;
    }
  }
  size_t stride = (((size_t)w * bpp + 31) / 32) * 4;
  if (off + stride * h > b.size()) return nullptr;
  FlImage* img = fl::new_image(w, h);
  if (!img) return nullptr;
  for (int y = 0; y < h; ++y) {
    const uint8_t* row = p + off + stride * (top_down ? y : h - 1 - y);
    uint8_t* o = &img->px[(size_t)y * w * 4];
    switch (bpp) {
      case 1:
        for (int x = 0; x < w; ++x) {
          int v = (row[x >> 3] >> (7 - (x & 7))) & 1;
          memcpy(o + 4 * x, pal[v], 3);
          o[4 * x + 3] = 255;
        }
        break;
      case 4:
        for (int x = 0; x < w; ++x) {
          int v = (row[x >> 1] >> ((x & 1) ? 0 : 4)) & 15;
          memcpy(o + 4 * x, pal[v], 3);
          o[4 * x + 3] = 255;
        }
        break;
      case 8:
        for (int x = 0; x < w; ++x) {
          memcpy(o + 4 * x, pal[row[x]], 3);
          o[4 * x + 3] = 255;
        }
        break;
      case 24:
        for (int x = 0; x < w; ++x) {
          o[4 * x] = row[3 * x + 2];
          o[4 * x + 1] = row[3 * x + 1];
          o[4 * x + 2] = row[3 * x];
          o[4 * x + 3] = 255;
        }
        break;
      case 32:
        for (int x = 0; x < w; ++x) {
          o[4 * x] = row[4 * x + 2];
          o[4 * x + 1] = row[4 * x + 1];
          o[4 * x + 2] = row[4 * x];
          o[4 * x + 3] = 255;
        }
        break;
      default:
        fl_image_free(img);
        return nullptr;
    }
  }
  return img;
}

FlImage* decode_any(const std::string& b, Fmt f, double& dpi) {
  if (f == Fmt::Bmp) {
    if (FlImage* img = bmp_decode(b, dpi)) return img;
  }
  if (f == Fmt::Jpeg) {
    std::vector<uint8_t> px;
    int w, h, ch;
    if (!fl::codec::jpeg_decode((const uint8_t*)b.data(), b.size(), px, w, h, ch)) return nullptr;
    FlImage* img = fl::new_image(w, h);
    if (!img) return nullptr;
    uint8_t* o = img->px.data();
    size_t n = (size_t)w * h;
    for (size_t k = 0; k < n; ++k, o += 4) {
      if (ch == 1) {
        o[0] = o[1] = o[2] = px[k];
      } else if (ch == 3) {
        memcpy(o, &px[k * 3], 3);
      } else {  // CMYK → RGB
        const uint8_t* c = &px[k * 4];
        o[0] = (uint8_t)(255 - std::min(255, c[0] + c[3]));
        o[1] = (uint8_t)(255 - std::min(255, c[1] + c[3]));
        o[2] = (uint8_t)(255 - std::min(255, c[2] + c[3]));
      }
      o[3] = 255;
    }
    return img;
  }
  if (FlImage* img = fl_image_load_memory((const uint8_t*)b.data(), b.size())) return img;
  // TIFF e outros: pelo caminho de arquivo (WIC no Windows)
  std::string tmp = fl::join(fl::temp_dir(), "filume-scan-" + std::to_string(std::hash<std::thread::id>{}(
                                                                std::this_thread::get_id())) + ".tif");
  if (!fl::write_file(tmp, b.data(), b.size())) return nullptr;
  FlImage* img = fl_image_load(tmp.c_str());
  std::remove(tmp.c_str());
  return img;
}

// --------------------------------------------------------------- jpegli (NAPS2)

#ifdef _WIN32
typedef int(__cdecl* JpegliCompress)(const void*, int, int, int, int, int, double, double, uint8_t**, size_t*, char*,
                                     int);
typedef void(__cdecl* JpegliFree)(void*);
struct Jpegli {
  JpegliCompress compress = nullptr;
  JpegliFree free = nullptr;
};
const Jpegli& jpegli() {
  static Jpegli j = [] {
    Jpegli r;
    if (const char* off = std::getenv("FILUME_NO_JPEGLI"); off && *off) return r;
    std::string d = fl::exe_dir();
    for (const char* rel : {"engines\\naps2\\App\\lib\\_win64\\naps2_jpeg.dll", "engines\\naps2\\lib\\_win64\\naps2_jpeg.dll",
                            "naps2_jpeg.dll"}) {
      std::string p = fl::join(d, rel);
      if (!fl::file_exists(p)) continue;
      HMODULE m = LoadLibraryExW(fl::widen(p).c_str(), nullptr, LOAD_WITH_ALTERED_SEARCH_PATH);
      if (!m) continue;
      r.compress = (JpegliCompress)(void*)GetProcAddress(m, "naps2_jpeg_compress");
      r.free = (JpegliFree)(void*)GetProcAddress(m, "naps2_jpeg_free");
      if (r.compress && r.free) break;
      r = Jpegli{};
    }
    return r;
  }();
  return j;
}
#endif

// px: pixels intercalados com `ch` canais (1 ou 3) ou RGBA (ch = 4, alfa ignorado).
bool encode_jpeg(const uint8_t* px, int w, int h, int ch, int quality, double dpi, std::string& out, bool& used_jpegli) {
  used_jpegli = false;
#ifdef _WIN32
  const Jpegli& j = jpegli();
  if (j.compress && ch != 1) {
    uint8_t* data = nullptr;
    size_t size = 0;
    char err[256] = {};
    int fmt = ch == 4 ? 2 : 0;  // NAPS2_JPEG_PIXEL_RGBA32 / RGB24
    if (j.compress(px, w, h, w * ch, fmt, quality, dpi, dpi, &data, &size, err, sizeof err) == 0 && data) {
      out.assign((const char*)data, size);
      j.free(data);
      used_jpegli = true;
      return true;
    }
  }
#else
  (void)dpi;
#endif
  if (ch == 4) {
    std::vector<uint8_t> rgb((size_t)w * h * 3);
    for (size_t k = 0, n = (size_t)w * h; k < n; ++k) memcpy(&rgb[k * 3], px + k * 4, 3);
    return fl::codec::jpeg(rgb.data(), w, h, 3, quality, out);
  }
  return fl::codec::jpeg(px, w, h, ch, quality, out);
}

// ------------------------------------------------------------- PDF de 1 página

struct PdfImage {
  std::string data, filter, colorspace, parms;
  int w = 0, h = 0, bpc = 8;
};

bool write_page_pdf(const std::string& path, const PdfImage& im, double dpi) {
  if (dpi <= 1) dpi = 300;
  char num[64];
  auto f = [&](double v) {
    snprintf(num, sizeof num, "%.3f", v);
    std::string s = num;
    while (s.back() == '0') s.pop_back();
    if (s.back() == '.') s.pop_back();
    return s;
  };
  std::string W = f(im.w * 72.0 / dpi), H = f(im.h * 72.0 / dpi);
  std::string out = "%PDF-1.4\n%\xE2\xE3\xCF\xD3\n";
  std::vector<size_t> off;
  auto obj = [&](const std::string& body) {
    off.push_back(out.size());
    out += std::to_string(off.size()) + " 0 obj\n" + body + "\nendobj\n";
  };
  obj("<< /Type /Catalog /Pages 2 0 R >>");
  obj("<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
  obj("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 " + W + " " + H +
      "] /Resources << /XObject << /Im0 4 0 R >> >> /Contents 5 0 R >>");
  std::string dict = "<< /Type /XObject /Subtype /Image /Width " + std::to_string(im.w) + " /Height " +
                     std::to_string(im.h) + " /ColorSpace " + im.colorspace + " /BitsPerComponent " +
                     std::to_string(im.bpc) + " /Filter " + im.filter + (im.parms.empty() ? "" : " /DecodeParms " + im.parms) +
                     " /Length " + std::to_string(im.data.size()) + " >>\nstream\n";
  off.push_back(out.size());
  out += "4 0 obj\n" + dict;
  out += im.data;
  out += "\nendstream\nendobj\n";
  std::string content = "q " + W + " 0 0 " + H + " 0 0 cm /Im0 Do Q";
  obj("<< /Length " + std::to_string(content.size()) + " >>\nstream\n" + content + "\nendstream");
  size_t xref = out.size();
  out += "xref\n0 " + std::to_string(off.size() + 1) + "\n0000000000 65535 f \n";
  for (size_t o : off) {
    snprintf(num, sizeof num, "%010zu 00000 n \n", o);
    out += num;
  }
  out += "trailer\n<< /Size " + std::to_string(off.size() + 1) + " /Root 1 0 R >>\nstartxref\n" +
         std::to_string(xref) + "\n%%EOF\n";
  std::string tmp = path + ".part";
  if (!fl::write_file(tmp, out.data(), out.size())) return false;
  std::remove(path.c_str());
  return std::rename(tmp.c_str(), path.c_str()) == 0;
}

int otsu(const std::vector<int>& hist, size_t total) {
  double sum = 0;
  for (int i = 0; i < 256; ++i) sum += (double)i * hist[i];
  double sb = 0, wb = 0, best = -1;
  int t = 128;
  for (int i = 0; i < 256; ++i) {
    wb += hist[i];
    if (wb == 0) continue;
    double wf = (double)total - wb;
    if (wf <= 0) break;
    sb += (double)i * hist[i];
    double mb = sb / wb, mf = (sum - sb) / wf;
    double v = wb * wf * (mb - mf) * (mb - mf);
    if (v > best) {
      best = v;
      t = i;
    }
  }
  return t;
}

// ------------------------------------------------------------------ pipeline

struct Raw {
  int index = 0;
  std::string bytes;
  double dpi = 0;
};

class Pipeline final : public Sink {
 public:
  Pipeline(const FlScanRequest& r, const FlScanCallbacks* cb, const volatile int32_t* cancel)
      : req_(r), cancel_(cancel) {
    if (cb) cb_ = *cb;
    bw_ = fl::lower(req_.bitdepth) == "bw";
    gray_ = fl::lower(req_.bitdepth) == "gray";
    quality_ = req_.jpeg_quality > 0 ? std::clamp((int)req_.jpeg_quality, 10, 100) : 85;
    static std::atomic<unsigned> run{0};
    prefix_ = "scan-" + std::to_string((unsigned long long)std::chrono::steady_clock::now().time_since_epoch().count() % 100000000ULL) +
              "-" + std::to_string(run++) + "-";
    unsigned hw = std::max(1u, std::thread::hardware_concurrency());
    int n = (int)std::clamp(hw > 2 ? hw - 1 : 1u, 1u, 4u);
    // 0 = processa dentro do callback do driver, em série (como o NAPS2): só para comparar
    if (const char* e = std::getenv("FILUME_SCAN_THREADS")) n = std::clamp(atoi(e), 0, 16);
    inline_ = n == 0;
    max_queue_ = n + 2;
    for (int i = 0; i < n; ++i) workers_.emplace_back([this] { work(); });
  }

  ~Pipeline() override { finish(); }

  void page_start() override {
    if (cb_.page_start) cb_.page_start(cb_.user, started_);
    cur_ = started_++;
  }
  void progress(float f) override {
    if (cb_.progress) cb_.progress(cb_.user, cur_, std::clamp(f, 0.f, 1.f));
  }
  void page(std::string&& bytes, double dpi) override {
    if (bytes.empty()) return;  // NAPS2: "Ignoring empty stream from WIA"
    if (inline_) {
      Raw raw{received_++, std::move(bytes), dpi};
      Done d;
      d.index = raw.index;
      if (!cancelled()) d.ok = process(raw, d);
      emit(std::move(d));
      return;
    }
    std::unique_lock<std::mutex> l(m_);
    space_.wait(l, [&] { return q_.size() < (size_t)max_queue_ || stop_; });
    q_.push_back(Raw{received_++, std::move(bytes), dpi});
    ready_.notify_one();
  }
  bool cancelled() const override { return cancel_ && *cancel_ != 0; }

  // Espera as páginas em processamento e devolve quantas foram entregues.
  int finish() {
    {
      std::lock_guard<std::mutex> l(m_);
      if (stop_) return delivered_;
      stop_ = true;
    }
    ready_.notify_all();
    space_.notify_all();
    for (auto& t : workers_) t.join();
    workers_.clear();
    return delivered_;
  }
  const std::string& error() const { return error_; }

 private:
  void work() {
    for (;;) {
      Raw raw;
      {
        std::unique_lock<std::mutex> l(m_);
        ready_.wait(l, [&] { return !q_.empty() || stop_; });
        if (q_.empty()) return;
        raw = std::move(q_.front());
        q_.pop_front();
        space_.notify_one();
      }
      Done d;
      d.index = raw.index;
      if (!cancelled()) d.ok = process(raw, d);
      emit(std::move(d));
    }
  }

  struct Done {
    int index = 0;
    bool ok = false;
    std::string path, err;
    int w = 0, h = 0;
    double dpi = 0, skew = 0;
    bool passthrough = false;
  };

  bool process(Raw& raw, Done& d) {
    Fmt fmt = sniff(raw.bytes);
    double dpi = raw.dpi > 0 ? raw.dpi : (req_.dpi > 0 ? req_.dpi : 300);
    d.path = fl::join(req_.out_dir, prefix_ + std::to_string(raw.index + 1) + ".pdf");

    // 1) JPEG do scanner: só os cabeçalhos; vai direto se nada precisar mudar.
    JpegInfo ji;
    bool jpeg_ok = fmt == Fmt::Jpeg && jpeg_info(raw.bytes, ji) && (ji.comps == 1 || ji.comps == 3);
    bool want_gray_conv = gray_ && ji.comps == 3;
    if (jpeg_ok && !req_.deskew && !bw_ && !want_gray_conv) return passthrough(raw, ji, dpi, d);

    double file_dpi = 0;
    FlImage* img = decode_any(raw.bytes, fmt, file_dpi);
    if (!img) {
      d.err = "O scanner enviou uma imagem que não pôde ser lida (falha de comunicação?).";
      return false;
    }
    if (raw.dpi <= 0 && file_dpi > 1) dpi = file_dpi;
    if (req_.deskew) {
      double a = fl_image_skew_angle(img);
      if (std::fabs(a) >= 0.05) {
        FlImage* r = fl_image_rotate_free(img, -a, 255);
        if (r) {
          fl_image_free(img);
          img = r;
          d.skew = a;
        }
      } else if (jpeg_ok && !bw_ && !want_gray_conv) {
        fl_image_free(img);
        return passthrough(raw, ji, dpi, d);  // já estava reta: sem recompressão
      }
    }
    bool ok = encode(img, dpi, d);
    fl_image_free(img);
    return ok;
  }

  bool passthrough(Raw& raw, const JpegInfo& ji, double dpi, Done& d) {
    PdfImage im;
    im.w = ji.w;
    im.h = ji.h;
    im.filter = "/DCTDecode";
    im.colorspace = ji.comps == 1 ? "/DeviceGray" : "/DeviceRGB";
    im.data = std::move(raw.bytes);
    if (!write_page_pdf(d.path, im, dpi)) {
      d.err = "Não foi possível gravar a página digitalizada.";
      return false;
    }
    d.w = ji.w;
    d.h = ji.h;
    d.dpi = dpi;
    d.passthrough = true;
    return true;
  }

  bool encode(const FlImage* img, double dpi, Done& d) {
    const int w = img->w, h = img->h;
    const size_t n = (size_t)w * h;
    const uint8_t* px = img->px.data();
    PdfImage im;
    im.w = w;
    im.h = h;
    bool grayish = gray_ || bw_;
    if (!grayish) {
      // o scanner às vezes entrega cinza em RGB: detecta e economiza 2/3
      grayish = true;
      for (size_t k = 0; k < n; k += 7) {
        const uint8_t* p = px + k * 4;
        if (std::abs(p[0] - p[1]) > 3 || std::abs(p[1] - p[2]) > 3) {
          grayish = false;
          break;
        }
      }
    }
    if (bw_) {
      std::vector<uint8_t> g(n);
      std::vector<int> hist(256, 0);
      for (size_t k = 0; k < n; ++k) {
        const uint8_t* p = px + k * 4;
        g[k] = (uint8_t)((p[0] * 77 + p[1] * 150 + p[2] * 29) >> 8);
        hist[g[k]]++;
      }
      int t = std::clamp(otsu(hist, n), 90, 190);
      for (size_t k = 0; k < n; ++k) g[k] = g[k] <= t ? 1 : 0;
      im.data = fl::codec::ccitt(g, w, h);
      im.filter = "/CCITTFaxDecode";
      im.colorspace = "/DeviceGray";
      im.bpc = 1;
      im.parms = "<< /K -1 /Columns " + std::to_string(w) + " /Rows " + std::to_string(h) + " >>";
      if (im.data.empty()) {
        d.err = "Falha ao comprimir a página em preto e branco.";
        return false;
      }
    } else if (grayish) {
      std::vector<uint8_t> g(n);
      for (size_t k = 0; k < n; ++k) {
        const uint8_t* p = px + k * 4;
        g[k] = (uint8_t)((p[0] * 77 + p[1] * 150 + p[2] * 29) >> 8);
      }
      bool jl;
      if (!encode_jpeg(g.data(), w, h, 1, quality_, dpi, im.data, jl)) {
        d.err = "Falha ao comprimir a página.";
        return false;
      }
      im.filter = "/DCTDecode";
      im.colorspace = "/DeviceGray";
    } else {
      bool jl;
      if (!encode_jpeg(px, w, h, 4, quality_, dpi, im.data, jl)) {
        d.err = "Falha ao comprimir a página.";
        return false;
      }
      im.filter = "/DCTDecode";
      im.colorspace = "/DeviceRGB";
    }
    if (!write_page_pdf(d.path, im, dpi)) {
      d.err = "Não foi possível gravar a página digitalizada.";
      return false;
    }
    d.w = w;
    d.h = h;
    d.dpi = dpi;
    return true;
  }

  // Entrega na ordem do scanner, mesmo que as threads terminem fora de ordem.
  void emit(Done&& d) {
    std::lock_guard<std::mutex> l(emit_m_);
    pending_[d.index] = std::move(d);
    while (!pending_.empty() && pending_.begin()->first == next_) {
      Done x = std::move(pending_.begin()->second);
      pending_.erase(pending_.begin());
      ++next_;
      if (!x.ok) {
        if (error_.empty() && !x.err.empty()) error_ = x.err;
        continue;
      }
      FlScanPage p{};
      p.index = delivered_;
      p.pdf_path = x.path.c_str();
      p.width = x.w;
      p.height = x.h;
      p.dpi = x.dpi;
      p.passthrough = x.passthrough;
      p.skew = x.skew;
      ++delivered_;
      if (cb_.page) cb_.page(cb_.user, &p);
    }
  }

  FlScanRequest req_;
  FlScanCallbacks cb_{};
  const volatile int32_t* cancel_;
  bool bw_ = false, gray_ = false, inline_ = false;
  int quality_ = 85;
  std::string prefix_;
  std::vector<std::thread> workers_;
  std::mutex m_;
  std::condition_variable ready_, space_;
  std::deque<Raw> q_;
  int max_queue_ = 4;
  bool stop_ = false;
  int received_ = 0, started_ = 0, cur_ = 0;
  std::mutex emit_m_;
  std::map<int, Done> pending_;
  int next_ = 0, delivered_ = 0;
  std::string error_;
};

}  // namespace

// --------------------------------------------------------- scanner de teste
// Gera páginas sintéticas (linhas de "texto" levemente tortas) com o mesmo
// fluxo do WIA. Variáveis: FILUME_SCAN_FAKE_PAGES, _MS (atraso por página),
// _FORMAT (bmp|jpeg|png|bmp1), _SKEW (graus), _ERROR (jam:N | empty | busy |
// offline | cover | garbage:N), _DIR (pasta com imagens a usar no lugar).

static std::string fake_page(int w, int h, double skew, int index, const std::string& fmt, int dpi) {
  FlImage* img = fl::new_image(w, h);
  if (!img) return {};
  std::fill(img->px.begin(), img->px.end(), (uint8_t)255);
  double s = std::sin(skew * 3.14159265358979 / 180.0), c = std::cos(skew * 3.14159265358979 / 180.0);
  int line_h = std::max(4, dpi / 12), gap = std::max(6, dpi / 6);
  unsigned seed = 1234u + index * 77u;
  for (int y0 = h / 10 + (index % 3) * 5; y0 < h * 9 / 10; y0 += line_h + gap) {
    for (int x0 = w / 10; x0 < w * 9 / 10;) {
      seed = seed * 1103515245u + 12345u;
      int word = (int)(dpi / 6 + (seed >> 16) % (dpi / 2 + 1));
      for (int yy = 0; yy < line_h; ++yy)
        for (int xx = 0; xx < word && x0 + xx < w * 9 / 10; ++xx) {
          double x = x0 + xx - w / 2.0, y = y0 + yy - h / 2.0;
          int rx = (int)(x * c - y * s + w / 2.0), ry = (int)(x * s + y * c + h / 2.0);
          if (rx < 0 || ry < 0 || rx >= w || ry >= h) continue;
          uint8_t* p = &img->px[((size_t)ry * w + rx) * 4];
          p[0] = 20;
          p[1] = 20;
          p[2] = (uint8_t)(index % 2 ? 120 : 20);  // um pouco de cor
        }
      x0 += word + dpi / 10;
    }
  }
  std::string out;
  if (fmt == "jpeg") {
    std::vector<uint8_t> rgb((size_t)w * h * 3);
    for (size_t k = 0; k < (size_t)w * h; ++k) memcpy(&rgb[k * 3], &img->px[k * 4], 3);
    fl::codec::jpeg(rgb.data(), w, h, 3, 90, out);
  } else if (fmt == "png") {
    size_t len = 0;
    uint8_t* d = fl_image_encode(img, FL_FMT_PNG, 90, &len);
    if (d) out.assign((const char*)d, len);
    fl_free(d);
  } else {
    // BMP como o WIA entrega: 24 bits (ou 1 bit com "bmp1"), de baixo para cima
    bool one = fmt == "bmp1";
    int bpp = one ? 1 : 24;
    size_t stride = (((size_t)w * bpp + 31) / 32) * 4;
    uint32_t pal = one ? 8 : 0, off = 54 + pal;
    out.assign(off + stride * h, '\0');
    auto w32 = [&](size_t at, uint32_t v) { memcpy(&out[at], &v, 4); };
    out[0] = 'B';
    out[1] = 'M';
    w32(2, (uint32_t)out.size());
    w32(10, off);
    w32(14, 40);
    w32(18, (uint32_t)w);
    w32(22, (uint32_t)h);
    uint16_t planes = 1, bp = (uint16_t)bpp;
    memcpy(&out[26], &planes, 2);
    memcpy(&out[28], &bp, 2);
    uint32_t ppm = (uint32_t)std::lround(dpi / 0.0254);
    w32(38, ppm);
    w32(42, ppm);
    if (one) {
      w32(46, 2);
      w32(54, 0x00000000);
      w32(58, 0x00FFFFFF);
    }
    for (int y = 0; y < h; ++y) {
      uint8_t* row = (uint8_t*)&out[off + stride * (h - 1 - y)];
      const uint8_t* src = &img->px[(size_t)y * w * 4];
      for (int x = 0; x < w; ++x) {
        if (one) {
          if (src[4 * x] > 128) row[x >> 3] |= (uint8_t)(0x80 >> (x & 7));
        } else {
          row[3 * x] = src[4 * x + 2];
          row[3 * x + 1] = src[4 * x + 1];
          row[3 * x + 2] = src[4 * x];
        }
      }
    }
  }
  fl_image_free(img);
  return out;
}

static std::string env(const char* k, const char* def = "") {
  const char* v = std::getenv(k);
  return v && *v ? v : def;
}

int fake_scan(const FlScanRequest& r, Sink& sink) {
  std::string src = fl::lower(r.source);
  bool feeder = src == "feeder" || src == "duplex";
  int pages = atoi(env("FILUME_SCAN_FAKE_PAGES", feeder ? (src == "duplex" ? "4" : "3") : "1").c_str());
  int delay = atoi(env("FILUME_SCAN_FAKE_MS", "0").c_str());
  std::string fmt = env("FILUME_SCAN_FAKE_FORMAT", "bmp");
  double skew = atof(env("FILUME_SCAN_FAKE_SKEW", "0").c_str());
  std::string err = env("FILUME_SCAN_FAKE_ERROR");
  int dpi = r.dpi > 0 ? r.dpi : 200;
  PaperSize ps = paper_size(r.pagesize);
  if (ps.w == 0) ps = {8500, 11690};
  int w = std::max(16, ps.w * dpi / 1000), h = std::max(16, ps.h * dpi / 1000);

  auto code_of = [](const std::string& e) -> int {
    if (e.rfind("jam", 0) == 0) return fail(FL_SCAN_PAPER_JAM, "Papel preso no scanner.");
    if (e == "busy") return fail(FL_SCAN_BUSY, "O scanner está ocupado.");
    if (e == "offline") return fail(FL_SCAN_OFFLINE, "O scanner está desligado ou desconectado.");
    if (e == "cover") return fail(FL_SCAN_COVER_OPEN, "A tampa do scanner está aberta.");
    return fail(FL_SCAN_FAILED, "Erro do scanner de teste.");
  };
  if (err == "busy" || err == "offline" || err == "cover") return code_of(err);
  if (err == "empty") return fail(FL_SCAN_FEEDER_EMPTY, "Não há papel no alimentador.");
  int fail_after = -1, garbage_at = -1;
  if (err.rfind("jam:", 0) == 0) fail_after = atoi(err.c_str() + 4);
  if (err.rfind("garbage:", 0) == 0) garbage_at = atoi(err.c_str() + 8);

  std::vector<std::string> files;
  if (std::string dir = env("FILUME_SCAN_FAKE_DIR"); !dir.empty()) {
    for (int i = 1; i <= 999; ++i) {
      for (const char* ext : {".jpg", ".bmp", ".png", ".tif"}) {
        std::string p = fl::join(dir, std::to_string(i) + ext);
        if (fl::file_exists(p)) files.push_back(p);
      }
    }
    if (!files.empty()) pages = (int)files.size();
  }

  for (int i = 0; i < pages; ++i) {
    if (sink.cancelled()) return 0;
    if (fail_after >= 0 && i == fail_after) return code_of("jam");
    sink.page_start();
    for (int k = 1; k <= 4; ++k) {
      if (delay > 0) std::this_thread::sleep_for(std::chrono::milliseconds(delay / 4));
      sink.progress(k / 4.f);
    }
    std::string bytes;
    if (!files.empty()) {
      std::vector<uint8_t> v;
      fl::read_file(files[i], v);
      bytes.assign(v.begin(), v.end());
    } else if (i == garbage_at) {
      bytes = "BM-isto-nao-e-uma-imagem";
    } else {
      bytes = fake_page(w, h, skew, i, fmt, dpi);
    }
    sink.page(std::move(bytes), dpi);
  }
  return 0;
}

std::string fake_devices() { return "fake:1\tScanner de teste do FiLume\n"; }

}  // namespace fl::scan

extern "C" {

int fl_scan_run(const FlScanRequest* req, const FlScanCallbacks* cb, const volatile int32_t* cancel) {
  using namespace fl::scan;
  if (!req) return fail(FL_SCAN_FAILED, "Pedido inválido.");
  std::string driver = fl::lower(req->driver);
  if (!req->out_dir[0] || !fl::make_dirs(req->out_dir))
    return fail(FL_SCAN_FAILED, "Não foi possível criar a pasta temporária da digitalização.");
  int rc;
  int pages;
  std::string perr;
  {
    Pipeline pipe(*req, cb, cancel);
    if (driver == "fake") {
      rc = fake_scan(*req, pipe);
    } else if (driver == "escl") {
      rc = escl_scan(*req, pipe);
    }
#ifdef _WIN32
    else if (driver == "wia") {
      rc = wia_scan(*req, pipe);
    }
#endif
    else {
      rc = fail(FL_SCAN_UNAVAILABLE, "Digitalização direta indisponível para \"" + driver + "\".");
    }
    std::string drv_err = fl_last_error() ? fl_last_error() : "";
    pages = pipe.finish();
    perr = pipe.error();
    if (rc != 0) fl::set_error(drv_err);
  }
  if (rc != 0) return rc;
  if (!perr.empty() && pages == 0) return fail(FL_SCAN_COMMUNICATION, perr);
  if (!perr.empty()) fl::set_error(perr);  // páginas boas entregues; aviso fica disponível
  return pages;
}

char* fl_scan_devices(const char* driver) {
  std::string d = fl::lower(driver ? driver : "");
  if (d == "fake") return fl::dup_cstr(fl::scan::fake_devices());
#ifdef _WIN32
  if (d == "wia") {
    bool ok = false;
    std::string s = fl::scan::wia_devices(ok);
    return ok ? fl::dup_cstr(s) : nullptr;
  }
#endif
  fl::set_error("Digitalização direta indisponível para \"" + d + "\".");
  return nullptr;
}

}  // extern "C"
