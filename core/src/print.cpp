// Impressão direta, sem programas externos:
//  * Windows: spooler (GDI) — qualquer impressora instalada (USB, rede, WSD,
//    compartilhada), com cópias, frente e verso, cor, papel e orientação
//    aplicados no DEVMODE do driver.
//  * Rede pelo IP: IPP / IPP Everywhere (a "irmã" de impressão do eSCL, usada
//    pelo AirPrint e Mopria). Envia PWG Raster, PDF ou JPEG, conforme o que a
//    impressora aceitar.
//  * Composição das folhas (várias páginas por folha, ajuste, margens).
#include <algorithm>
#include <cmath>
#include <map>
#include <string>
#include <vector>

#include "common.hpp"
#include "filume_core.h"
#include "image_internal.hpp"

#ifdef _WIN32
#include <winspool.h>
#endif

namespace {

uint8_t clamp8(double v) { return (uint8_t)std::max(0.0, std::min(255.0, std::round(v))); }

// ------------------------------------------------------------------ IPP

enum : uint8_t {
  TAG_OPERATION = 0x01,
  TAG_JOB = 0x02,
  TAG_END = 0x03,
  TAG_INTEGER = 0x21,
  TAG_BOOLEAN = 0x22,
  TAG_ENUM = 0x23,
  TAG_TEXT = 0x41,
  TAG_NAME = 0x42,
  TAG_KEYWORD = 0x44,
  TAG_URI = 0x45,
  TAG_CHARSET = 0x47,
  TAG_LANGUAGE = 0x48,
  TAG_MIME = 0x49,
};

struct IppWriter {
  std::string b;
  void u8(uint8_t v) { b.push_back((char)v); }
  void u16(uint16_t v) {
    u8((uint8_t)(v >> 8));
    u8((uint8_t)v);
  }
  void u32(uint32_t v) {
    u16((uint16_t)(v >> 16));
    u16((uint16_t)v);
  }
  void header(int major, uint16_t op, uint32_t id) {
    u8((uint8_t)major);
    u8(major == 1 ? 1 : 0);
    u16(op);
    u32(id);
  }
  void str(uint8_t tag, const std::string& name, const std::string& v) {
    u8(tag);
    u16((uint16_t)name.size());
    b += name;
    u16((uint16_t)v.size());
    b += v;
  }
  void integer(uint8_t tag, const std::string& name, int32_t v) {
    u8(tag);
    u16((uint16_t)name.size());
    b += name;
    u16(4);
    u32((uint32_t)v);
  }
  void boolean(const std::string& name, bool v) {
    u8(TAG_BOOLEAN);
    u16((uint16_t)name.size());
    b += name;
    u16(1);
    u8(v ? 1 : 0);
  }
};

struct IppValue {
  uint8_t tag = 0;
  std::string s;
  int32_t i = 0;
};

struct IppResponse {
  int status = -1;
  std::map<std::string, std::vector<IppValue>> attrs;
  std::string text(const std::string& k) const {
    auto it = attrs.find(k);
    return it == attrs.end() || it->second.empty() ? "" : it->second[0].s;
  }
  std::vector<std::string> list(const std::string& k) const {
    std::vector<std::string> out;
    auto it = attrs.find(k);
    if (it != attrs.end())
      for (const auto& v : it->second) out.push_back(v.s);
    return out;
  }
  bool flag(const std::string& k) const {
    auto it = attrs.find(k);
    return it != attrs.end() && !it->second.empty() && it->second[0].i != 0;
  }
};

bool ipp_parse(const std::string& d, IppResponse& r) {
  if (d.size() < 8) return false;
  auto rd16 = [&](size_t p) { return (int)(((uint8_t)d[p] << 8) | (uint8_t)d[p + 1]); };
  r.status = rd16(2);
  size_t p = 8;
  std::string last;
  int depth = 0;  // dentro de coleções (ignoradas)
  while (p < d.size()) {
    uint8_t tag = (uint8_t)d[p++];
    if (tag == TAG_END) break;
    if (tag < 0x10) continue;  // delimitador de grupo
    if (p + 2 > d.size()) return false;
    int nl = rd16(p);
    p += 2;
    if (p + nl + 2 > d.size()) return false;
    std::string name = d.substr(p, nl);
    p += nl;
    int vl = rd16(p);
    p += 2;
    if (p + vl > d.size()) return false;
    std::string val = d.substr(p, vl);
    p += vl;
    if (tag == 0x34) {  // begCollection
      if (depth == 0 && !name.empty()) last = name;
      ++depth;
      continue;
    }
    if (tag == 0x37) {  // endCollection
      if (depth > 0) --depth;
      continue;
    }
    if (depth > 0) continue;
    if (!name.empty()) last = name;
    IppValue v;
    v.tag = tag;
    if ((tag == TAG_INTEGER || tag == TAG_ENUM) && vl == 4)
      v.i = (int32_t)(((uint32_t)(uint8_t)val[0] << 24) | ((uint32_t)(uint8_t)val[1] << 16) |
                      ((uint32_t)(uint8_t)val[2] << 8) | (uint32_t)(uint8_t)val[3]);
    else if (tag == TAG_BOOLEAN && vl == 1)
      v.i = val[0] ? 1 : 0;
    else
      v.s = val;
    r.attrs[last].push_back(v);
  }
  return true;
}

struct IppTarget {
  std::string host;
  int port = 631;
  std::string path;
  std::string uri() const {
    std::string h = host.find(':') != std::string::npos ? "[" + host + "]" : host;
    return "ipp://" + h + ":" + std::to_string(port) + path;
  }
};

void ipp_operation_attrs(IppWriter& w, const IppTarget& t) {
  w.u8(TAG_OPERATION);
  w.str(TAG_CHARSET, "attributes-charset", "utf-8");
  w.str(TAG_LANGUAGE, "attributes-natural-language", "pt-br");
  w.str(TAG_URI, "printer-uri", t.uri());
}

bool ipp_call(const IppTarget& t, const std::string& body, IppResponse& r, int timeout_ms) {
  fl::HttpResult h;
  if (!fl::http_request(t.host, t.port, "POST", t.path, "application/ipp", body, h, timeout_ms)) return false;
  if (h.status != 200) {
    fl::set_error("A impressora respondeu HTTP " + std::to_string(h.status));
    return false;
  }
  if (!ipp_parse(h.body, r)) {
    fl::set_error("Resposta IPP inválida");
    return false;
  }
  return true;
}

bool ipp_get_attrs(IppTarget& t, IppResponse& r) {
  for (int major : {2, 1}) {
    IppWriter w;
    w.header(major, 0x000B, 1);  // Get-Printer-Attributes
    ipp_operation_attrs(w, t);
    w.str(TAG_NAME, "requesting-user-name", "FiLume");
    w.str(TAG_KEYWORD, "requested-attributes", "all");
    w.str(TAG_KEYWORD, "", "media-col-database");
    w.u8(TAG_END);
    r = IppResponse();
    if (!ipp_call(t, w.b, r, 8000)) return false;
    if (r.status == 0x0503 && major == 2) continue;  // versão não suportada
    return r.status < 0x0400;
  }
  return false;
}

// Descobre o caminho IPP (as impressoras usam /ipp/print, /ipp, /printers/x...).
bool ipp_locate(const std::string& host_in, IppTarget& t, IppResponse& r) {
  bool explicit_port = false;
  if (!fl::http_parse_host(host_in, 631, t.host, t.port, t.path, explicit_port)) {
    fl::set_error("Endereço inválido. Use o IP da impressora, ex.: 192.168.0.30");
    return false;
  }
  std::vector<std::string> paths;
  if (!t.path.empty()) paths.push_back(t.path);
  for (const char* p : {"/ipp/print", "/ipp", "/ipp/printer", "/"})
    if (std::find(paths.begin(), paths.end(), p) == paths.end()) paths.push_back(p);
  std::vector<int> ports{t.port};
  if (!explicit_port) ports.push_back(80);
  std::string first_error;
  for (int port : ports) {
    for (const auto& p : paths) {
      IppTarget c = t;
      c.port = port;
      c.path = p;
      fl::clear_error();
      if (ipp_get_attrs(c, r)) {
        t = c;
        return true;
      }
      if (first_error.empty()) first_error = fl_last_error();
      // sem conexão nesta porta: não adianta tentar outros caminhos
      if (first_error.rfind("Não foi possível conectar", 0) == 0 && r.status < 0) break;
    }
  }
  fl::set_error(first_error.empty() ? "A impressora não respondeu ao IPP" : first_error);
  return false;
}

const char* media_keyword(int paper) {
  switch (paper) {
    case 1: return "na_letter_8.5x11in";
    case 2: return "na_legal_8.5x14in";
    case 3: return "iso_a5_148x210mm";
    default: return "iso_a4_210x297mm";
  }
}

// ------------------------------------------------------------------ PWG Raster

void put32(std::string& b, size_t off, uint32_t v) {
  b[off] = (char)(v >> 24);
  b[off + 1] = (char)(v >> 16);
  b[off + 2] = (char)(v >> 8);
  b[off + 3] = (char)v;
}

void put_str(std::string& b, size_t off, const std::string& s, size_t cap) {
  for (size_t i = 0; i < s.size() && i + 1 < cap; ++i) b[off + i] = s[i];
}

// Linha comprimida no esquema do PWG Raster (PackBits por pixel).
void encode_line(const uint8_t* line, int w, int bpp, std::string& out) {
  int x = 0;
  auto same = [&](int a, int b) { return std::memcmp(line + (size_t)a * bpp, line + (size_t)b * bpp, bpp) == 0; };
  while (x < w) {
    if (x + 1 < w && same(x, x + 1)) {
      int n = 2;
      while (x + n < w && n < 128 && same(x, x + n)) ++n;
      out.push_back((char)(n - 1));
      out.append((const char*)line + (size_t)x * bpp, bpp);
      x += n;
    } else {
      int n = 1;
      while (x + n < w && n < 128 && !(x + n + 1 < w && same(x + n, x + n + 1))) ++n;
      if (n == 1) {
        out.push_back((char)0);
      } else {
        out.push_back((char)(257 - n));
      }
      out.append((const char*)line + (size_t)x * bpp, (size_t)n * bpp);
      x += n;
    }
  }
}

}  // namespace

struct FlRaster {
  std::string data = "RaS2";
  int pages = 0;
};

#ifdef _WIN32
struct FlPrintJob {
  HDC dc = nullptr;
  bool started = false;
  int pages = 0;
};
#else
struct FlPrintJob {
  int unused = 0;
};
#endif

extern "C" {

// ------------------------------------------------------------ composição

FlImage* fl_image_compose(int32_t w, int32_t h, int32_t n, const FlImage* const* imgs, const int32_t* rects,
                          int32_t gray) {
  if (w <= 0 || h <= 0 || (size_t)w * h > (size_t)20000 * 20000) {
    fl::set_error("Tamanho de folha inválido");
    return nullptr;
  }
  FlImage* out = fl::new_image(w, h);
  if (!out) return nullptr;
  std::fill(out->px.begin(), out->px.end(), 255);
  for (int k = 0; k < n; ++k) {
    const FlImage* img = imgs[k];
    if (!img || img->w <= 0 || img->h <= 0) continue;
    const int32_t* r = rects + (size_t)k * 8;
    int dx = r[0], dy = r[1], dw = r[2], dh = r[3];
    if (dw <= 0 || dh <= 0) continue;
    int cx0 = std::max({0, r[4], dx}), cy0 = std::max({0, r[5], dy});
    int cx1 = std::min({w, r[4] + r[6], dx + dw}), cy1 = std::min({h, r[5] + r[7], dy + dh});
    double sx = (double)img->w / dw, sy = (double)img->h / dh;
    for (int y = cy0; y < cy1; ++y) {
      double fy = std::max(0.0, std::min(img->h - 1.0, (y - dy + 0.5) * sy - 0.5));
      int iy = (int)fy, iy1 = std::min(iy + 1, img->h - 1);
      double ay = fy - iy;
      uint8_t* o = &out->px[((size_t)y * w + cx0) * 4];
      for (int x = cx0; x < cx1; ++x, o += 4) {
        double fx = std::max(0.0, std::min(img->w - 1.0, (x - dx + 0.5) * sx - 0.5));
        int ix = (int)fx, ix1 = std::min(ix + 1, img->w - 1);
        double ax = fx - ix;
        const uint8_t* p00 = &img->px[((size_t)iy * img->w + ix) * 4];
        const uint8_t* p10 = &img->px[((size_t)iy * img->w + ix1) * 4];
        const uint8_t* p01 = &img->px[((size_t)iy1 * img->w + ix) * 4];
        const uint8_t* p11 = &img->px[((size_t)iy1 * img->w + ix1) * 4];
        double c[4];
        for (int ch = 0; ch < 4; ++ch)
          c[ch] = p00[ch] * (1 - ax) * (1 - ay) + p10[ch] * ax * (1 - ay) + p01[ch] * (1 - ax) * ay + p11[ch] * ax * ay;
        double a = c[3] / 255.0;  // transparência sobre papel branco
        for (int ch = 0; ch < 3; ++ch) o[ch] = clamp8(c[ch] * a + 255.0 * (1 - a));
        o[3] = 255;
      }
    }
  }
  if (gray) {
    for (size_t i = 0; i < out->px.size(); i += 4) {
      uint8_t v = clamp8(0.2126 * out->px[i] + 0.7152 * out->px[i + 1] + 0.0722 * out->px[i + 2]);
      out->px[i] = out->px[i + 1] = out->px[i + 2] = v;
    }
  }
  return out;
}

// ------------------------------------------------------------ PWG Raster

FlRaster* fl_raster_new(void) { return new FlRaster(); }

void fl_raster_free(FlRaster* r) { delete r; }

int fl_raster_add(FlRaster* r, const FlImage* img, int32_t dpi, int32_t color, int32_t duplex) {
  if (!r || !img) return 0;
  int bpp = color ? 3 : 1;
  std::string hdr(1796, '\0');
  put_str(hdr, 0, "PwgRaster", 64);
  put32(hdr, 272, duplex ? 1 : 0);
  put32(hdr, 276, (uint32_t)dpi);
  put32(hdr, 280, (uint32_t)dpi);
  put32(hdr, 352, (uint32_t)std::lround(img->w * 72.0 / dpi));
  put32(hdr, 356, (uint32_t)std::lround(img->h * 72.0 / dpi));
  put32(hdr, 368, duplex == 2 ? 1 : 0);  // Tumble (borda curta)
  put32(hdr, 372, (uint32_t)img->w);
  put32(hdr, 376, (uint32_t)img->h);
  put32(hdr, 384, 8);
  put32(hdr, 388, (uint32_t)(8 * bpp));
  put32(hdr, 392, (uint32_t)(img->w * bpp));
  put32(hdr, 396, 0);              // chunky
  put32(hdr, 400, color ? 19 : 18);  // sRGB | sGray
  put32(hdr, 420, (uint32_t)bpp);
  put32(hdr, 452, 0);  // TotalPageCount desconhecido
  put32(hdr, 456, 1);  // CrossFeedTransform
  put32(hdr, 460, 1);  // FeedTransform
  put32(hdr, 472, (uint32_t)img->w);
  put32(hdr, 476, (uint32_t)img->h);
  put32(hdr, 480, 0xFFFFFF);  // AlternatePrimary
  r->data += hdr;
  std::vector<uint8_t> line((size_t)img->w * bpp), prev;
  int repeat = 0;
  auto flush = [&]() {
    if (prev.empty()) return;
    r->data.push_back((char)repeat);
    encode_line(prev.data(), img->w, bpp, r->data);
  };
  for (int y = 0; y < img->h; ++y) {
    const uint8_t* src = &img->px[(size_t)y * img->w * 4];
    for (int x = 0; x < img->w; ++x) {
      if (color) {
        std::memcpy(&line[(size_t)x * 3], src + (size_t)x * 4, 3);
      } else {
        const uint8_t* p = src + (size_t)x * 4;
        line[x] = clamp8(0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]);
      }
    }
    if (!prev.empty() && line == prev && repeat < 255) {
      ++repeat;
      continue;
    }
    flush();
    prev = line;
    repeat = 0;
  }
  flush();
  ++r->pages;
  return 1;
}

int fl_raster_take(FlRaster* r, uint8_t** data, size_t* len) {
  if (!r || !data || !len) return 0;
  *len = r->data.size();
  *data = (uint8_t*)std::malloc(r->data.size());
  if (!*data) return 0;
  std::memcpy(*data, r->data.data(), r->data.size());
  return 1;
}

// ------------------------------------------------------------ IPP

int fl_ipp_probe(const char* host, char** info) {
  fl::clear_error();
  if (info) *info = nullptr;
  IppTarget t;
  IppResponse r;
  if (!ipp_locate(host ? host : "", t, r)) return 0;
  std::string name = r.text("printer-make-and-model");
  if (name.empty()) name = r.text("printer-info");
  if (name.empty()) name = r.text("printer-name");
  if (name.empty()) name = "Impressora IPP";
  std::string formats;
  for (const auto& f : r.list("document-format-supported")) formats += f + " ";
  bool color = r.flag("color-supported");
  if (!color)
    for (const auto& m : r.list("print-color-mode-supported"))
      if (m == "color") color = true;
  bool duplex = false;
  for (const auto& s : r.list("sides-supported"))
    if (s.find("two-sided") != std::string::npos) duplex = true;
  std::string media;
  for (const auto& m : r.list("media-supported")) media += m + " ";
  std::string state;
  auto it = r.attrs.find("printer-state");
  if (it != r.attrs.end() && !it->second.empty())
    state = it->second[0].i == 5 ? "parada" : it->second[0].i == 4 ? "imprimindo" : "pronta";
  std::string msg = r.text("printer-state-message");
  for (char& c : msg)
    if (c == '\n' || c == '\r') c = ' ';
  std::string back = r.text("pwg-raster-document-sheet-back");
  std::string out = name + "\n" + t.host + ":" + std::to_string(t.port) + t.path + "\n" + formats + "\n" +
                    (color ? "1" : "0") + "\n" + (duplex ? "1" : "0") + "\n" + media + "\n" + state +
                    (msg.empty() ? "" : " · " + msg) + "\n" + back;
  if (info) *info = fl::dup_cstr(out);
  return 1;
}

int fl_ipp_print(const char* target, const char* doc_name, const char* format, const FlPrintSettings* s,
                 const uint8_t* data, size_t len, char** info) {
  fl::clear_error();
  if (info) *info = nullptr;
  if (!target || !format || !s || !data) return 0;
  IppTarget t;
  bool explicit_port = false;
  if (!fl::http_parse_host(target, 631, t.host, t.port, t.path, explicit_port)) {
    fl::set_error("Endereço da impressora inválido");
    return 0;
  }
  if (t.path.empty()) t.path = "/ipp/print";
  std::string body;
  int status = -1;
  std::string msg, job;
  for (int major : {2, 1}) {
    IppWriter w;
    w.header(major, 0x0002, 2);  // Print-Job
    ipp_operation_attrs(w, t);
    w.str(TAG_NAME, "requesting-user-name", "FiLume");
    w.str(TAG_NAME, "job-name", doc_name && *doc_name ? doc_name : "FiPDF");
    w.str(TAG_MIME, "document-format", format);
    w.u8(TAG_JOB);
    if (s->copies > 1) {
      w.integer(TAG_INTEGER, "copies", s->copies);
      w.str(TAG_KEYWORD, "multiple-document-handling",
            s->collate ? "separate-documents-collated-copies" : "separate-documents-uncollated-copies");
    }
    w.str(TAG_KEYWORD, "sides",
          s->duplex == 1 ? "two-sided-long-edge" : s->duplex == 2 ? "two-sided-short-edge" : "one-sided");
    w.str(TAG_KEYWORD, "print-color-mode", s->color ? "color" : "monochrome");
    w.str(TAG_KEYWORD, "media", media_keyword(s->paper));
    if (std::string(format) == "application/pdf" || std::string(format) == "application/octet-stream")
      w.str(TAG_KEYWORD, "print-scaling", "none");
    w.u8(TAG_END);
    body = w.b;
    body.append((const char*)data, len);
    IppResponse r;
    if (!ipp_call(t, body, r, 180000)) return 0;
    status = r.status;
    msg = r.text("status-message");
    auto it = r.attrs.find("job-id");
    if (it != r.attrs.end() && !it->second.empty()) job = std::to_string(it->second[0].i);
    if (status == 0x0503 && major == 2) continue;
    break;
  }
  if (status >= 0x0400) {
    std::string why = status == 0x040A   ? "formato de documento não aceito"
                      : status == 0x0507 ? "impressora sem papel ou parada"
                      : status == 0x0506 ? "impressora não aceita trabalhos agora"
                                         : "código 0x" + [&] {
                                             char b[8];
                                             std::snprintf(b, sizeof b, "%04X", status);
                                             return std::string(b);
                                           }();
    fl::set_error("A impressora recusou o trabalho (" + why + (msg.empty() ? "" : ": " + msg) + ")");
    return 0;
  }
  if (info) *info = fl::dup_cstr(job);
  return 1;
}

// ------------------------------------------------------------ Windows (spooler)

#ifdef _WIN32

char* fl_printers_list(void) {
  DWORD need = 0, count = 0;
  DWORD flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
  EnumPrintersW(flags, nullptr, 4, nullptr, 0, &need, &count);
  std::vector<BYTE> buf(need ? need : 1);
  std::string out;
  wchar_t def[512];
  DWORD dl = 512;
  std::wstring defname = GetDefaultPrinterW(def, &dl) ? def : L"";
  if (need && EnumPrintersW(flags, nullptr, 4, buf.data(), need, &need, &count)) {
    auto* info = reinterpret_cast<PRINTER_INFO_4W*>(buf.data());
    for (DWORD i = 0; i < count; ++i) {
      std::wstring n = info[i].pPrinterName ? info[i].pPrinterName : L"";
      if (n.empty()) continue;
      out += fl::narrow(n) + "\t" + (n == defname ? "1" : "0") + "\n";
    }
  }
  return fl::dup_cstr(out);
}

int fl_printer_caps(const char* printer, FlPrinterCaps* caps) {
  if (!printer || !caps) return 0;
  std::memset(caps, 0, sizeof *caps);
  std::wstring name = fl::widen(printer);
  HANDLE h = nullptr;
  if (!OpenPrinterW((LPWSTR)name.c_str(), &h, nullptr)) {
    fl::set_error("Impressora não encontrada: " + std::string(printer));
    return 0;
  }
  DWORD need = 0;
  GetPrinterW(h, 2, nullptr, 0, &need);
  std::vector<BYTE> buf(need ? need : 1);
  std::wstring port;
  if (need && GetPrinterW(h, 2, buf.data(), need, &need)) {
    auto* pi = reinterpret_cast<PRINTER_INFO_2W*>(buf.data());
    if (pi->pPortName) port = pi->pPortName;
    if (pi->pDriverName) fl::copy_str(caps->driver, sizeof caps->driver, fl::narrow(pi->pDriverName));
    fl::copy_str(caps->port, sizeof caps->port, fl::narrow(port));
    caps->offline = (pi->Status & (PRINTER_STATUS_OFFLINE | PRINTER_STATUS_ERROR | PRINTER_STATUS_NOT_AVAILABLE)) ||
                    (pi->Attributes & PRINTER_ATTRIBUTE_WORK_OFFLINE);
  }
  ClosePrinter(h);
  const wchar_t* pp = port.empty() ? nullptr : port.c_str();
  caps->duplex = DeviceCapabilitiesW(name.c_str(), pp, DC_DUPLEX, nullptr, nullptr) == 1;
  caps->color = DeviceCapabilitiesW(name.c_str(), pp, DC_COLORDEVICE, nullptr, nullptr) == 1;
  caps->collate = DeviceCapabilitiesW(name.c_str(), pp, DC_COLLATE, nullptr, nullptr) == 1;
  int mc = DeviceCapabilitiesW(name.c_str(), pp, DC_COPIES, nullptr, nullptr);
  caps->max_copies = mc > 0 ? mc : 1;
  int np = DeviceCapabilitiesW(name.c_str(), pp, DC_PAPERS, nullptr, nullptr);
  if (np > 0) {
    std::vector<WORD> papers((size_t)np);
    DeviceCapabilitiesW(name.c_str(), pp, DC_PAPERS, (LPWSTR)papers.data(), nullptr);
    for (WORD p : papers) {
      if (p == DMPAPER_A4) caps->papers |= 1;
      if (p == DMPAPER_LETTER) caps->papers |= 2;
      if (p == DMPAPER_LEGAL) caps->papers |= 4;
      if (p == DMPAPER_A5) caps->papers |= 8;
    }
  }
  return 1;
}

static bool load_devmode(const std::wstring& name, const uint8_t* in, size_t in_len, std::vector<BYTE>& dm,
                         HANDLE* keep = nullptr) {
  HANDLE h = nullptr;
  if (!OpenPrinterW((LPWSTR)name.c_str(), &h, nullptr)) return false;
  LONG size = DocumentPropertiesW(nullptr, h, (LPWSTR)name.c_str(), nullptr, nullptr, 0);
  if (size <= 0) {
    ClosePrinter(h);
    return false;
  }
  dm.assign((size_t)size, 0);
  auto* d = reinterpret_cast<DEVMODEW*>(dm.data());
  DocumentPropertiesW(nullptr, h, (LPWSTR)name.c_str(), d, nullptr, DM_OUT_BUFFER);
  // preferências salvas (do mesmo driver): reaplica por cima do padrão
  if (in && in_len >= sizeof(DEVMODEW)) {
    auto* saved = reinterpret_cast<const DEVMODEW*>(in);
    if (std::wcsncmp(saved->dmDeviceName, d->dmDeviceName, CCHDEVICENAME) == 0 &&
        (size_t)saved->dmSize + saved->dmDriverExtra == in_len && in_len <= dm.size()) {
      std::vector<BYTE> merged(dm.size());
      std::memcpy(merged.data(), in, in_len);
      if (DocumentPropertiesW(nullptr, h, (LPWSTR)name.c_str(), reinterpret_cast<DEVMODEW*>(dm.data()),
                              reinterpret_cast<DEVMODEW*>(merged.data()), DM_IN_BUFFER | DM_OUT_BUFFER) < 0)
        DocumentPropertiesW(nullptr, h, (LPWSTR)name.c_str(), d, nullptr, DM_OUT_BUFFER);
    }
  }
  if (keep)
    *keep = h;
  else
    ClosePrinter(h);
  return true;
}

int fl_print_properties(const char* printer, const uint8_t* in, size_t in_len, uint8_t** out, size_t* out_len) {
  if (!printer || !out || !out_len) return -1;
  *out = nullptr;
  *out_len = 0;
  std::wstring name = fl::widen(printer);
  std::vector<BYTE> dm;
  HANDLE h = nullptr;
  if (!load_devmode(name, in, in_len, dm, &h)) {
    fl::set_error("Não foi possível abrir as preferências da impressora");
    return -1;
  }
  std::vector<BYTE> result(dm.size());
  LONG r = DocumentPropertiesW(GetActiveWindow(), h, (LPWSTR)name.c_str(), reinterpret_cast<DEVMODEW*>(result.data()),
                               reinterpret_cast<DEVMODEW*>(dm.data()), DM_IN_BUFFER | DM_IN_PROMPT | DM_OUT_BUFFER);
  ClosePrinter(h);
  if (r != IDOK) return 0;
  auto* d = reinterpret_cast<DEVMODEW*>(result.data());
  size_t n = (size_t)d->dmSize + d->dmDriverExtra;
  if (n > result.size()) n = result.size();
  *out = (uint8_t*)std::malloc(n);
  if (!*out) return -1;
  std::memcpy(*out, result.data(), n);
  *out_len = n;
  return 1;
}

FlPrintJob* fl_print_begin(const char* printer, const char* doc_name, const FlPrintSettings* s, const uint8_t* devmode,
                           size_t devmode_len) {
  fl::clear_error();
  if (!printer || !s) return nullptr;
  std::wstring name = fl::widen(printer);
  std::vector<BYTE> dm;
  if (!load_devmode(name, devmode, devmode_len, dm)) {
    fl::set_error("Impressora indisponível: " + std::string(printer));
    return nullptr;
  }
  auto* d = reinterpret_cast<DEVMODEW*>(dm.data());
  d->dmFields |= DM_COPIES | DM_COLLATE | DM_DUPLEX | DM_COLOR | DM_ORIENTATION | DM_PAPERSIZE;
  d->dmCopies = (short)std::max(1, std::min(9999, (int)s->copies));
  d->dmCollate = s->collate ? DMCOLLATE_TRUE : DMCOLLATE_FALSE;
  d->dmDuplex = s->duplex == 1 ? DMDUP_VERTICAL : s->duplex == 2 ? DMDUP_HORIZONTAL : DMDUP_SIMPLEX;
  d->dmColor = s->color ? DMCOLOR_COLOR : DMCOLOR_MONOCHROME;
  d->dmOrientation = s->landscape ? DMORIENT_LANDSCAPE : DMORIENT_PORTRAIT;
  d->dmPaperSize = s->paper == 1 ? DMPAPER_LETTER : s->paper == 2 ? DMPAPER_LEGAL : s->paper == 3 ? DMPAPER_A5 : DMPAPER_A4;
  if (s->dpi > 0) {
    d->dmFields |= DM_PRINTQUALITY | DM_YRESOLUTION;
    d->dmPrintQuality = (short)s->dpi;
    d->dmYResolution = (short)s->dpi;
  }
  // deixa o driver validar a combinação
  HANDLE h = nullptr;
  if (OpenPrinterW((LPWSTR)name.c_str(), &h, nullptr)) {
    std::vector<BYTE> fixed(dm.size());
    if (DocumentPropertiesW(nullptr, h, (LPWSTR)name.c_str(), reinterpret_cast<DEVMODEW*>(fixed.data()), d,
                            DM_IN_BUFFER | DM_OUT_BUFFER) >= 0)
      dm.swap(fixed);
    ClosePrinter(h);
  }
  HDC dc = CreateDCW(L"WINSPOOL", name.c_str(), nullptr, reinterpret_cast<DEVMODEW*>(dm.data()));
  if (!dc) {
    fl::set_error("Não foi possível preparar a impressora " + std::string(printer));
    return nullptr;
  }
  std::wstring title = fl::widen(doc_name && *doc_name ? doc_name : "FiPDF");
  DOCINFOW di{};
  di.cbSize = sizeof di;
  di.lpszDocName = title.c_str();
  if (StartDocW(dc, &di) <= 0) {
    DeleteDC(dc);
    fl::set_error("A impressora recusou o trabalho (ou a impressão foi cancelada)");
    return nullptr;
  }
  auto* job = new FlPrintJob();
  job->dc = dc;
  job->started = true;
  return job;
}

int fl_print_page(FlPrintJob* job, const FlImage* sheet) {
  if (!job || !job->dc || !sheet) return 0;
  HDC dc = job->dc;
  if (StartPage(dc) <= 0) {
    fl::set_error("Falha ao iniciar a página na impressora");
    return 0;
  }
  int pw = GetDeviceCaps(dc, PHYSICALWIDTH), ph = GetDeviceCaps(dc, PHYSICALHEIGHT);
  int ox = GetDeviceCaps(dc, PHYSICALOFFSETX), oy = GetDeviceCaps(dc, PHYSICALOFFSETY);
  if (pw <= 0 || ph <= 0) {
    pw = GetDeviceCaps(dc, HORZRES);
    ph = GetDeviceCaps(dc, VERTRES);
    ox = oy = 0;
  }
  SetStretchBltMode(dc, HALFTONE);
  SetBrushOrgEx(dc, 0, 0, nullptr);
  // Folha em tons de cinza (impressão P&B ou documento sem cor): envia 8 bits
  // por pixel com paleta de cinzas em vez de 24 bits. O spooler recebe 1/3 dos
  // dados e o driver processa bem menos, com o mesmo resultado impresso.
  const size_t npx = (size_t)sheet->w * sheet->h;
  bool gray = true;
  for (size_t i = 0; i < npx && gray; ++i) {
    const uint8_t* q = &sheet->px[i * 4];
    gray = q[0] == q[1] && q[1] == q[2];
  }
  struct {
    BITMAPINFOHEADER h;
    RGBQUAD pal[256];
  } bi{};
  bi.h.biSize = sizeof(BITMAPINFOHEADER);
  bi.h.biWidth = sheet->w;
  bi.h.biPlanes = 1;
  bi.h.biBitCount = gray ? 8 : 24;
  bi.h.biCompression = BI_RGB;
  if (gray) {
    bi.h.biClrUsed = 256;
    for (int k = 0; k < 256; ++k) bi.pal[k] = RGBQUAD{(BYTE)k, (BYTE)k, (BYTE)k, 0};
  }
  // envia em faixas (drivers costumam falhar com bitmaps muito grandes)
  const int band = 256;
  int stride = gray ? ((sheet->w + 3) & ~3) : ((sheet->w * 3 + 3) & ~3);
  std::vector<uint8_t> bits((size_t)stride * band);
  bool ok = true;
  for (int y0 = 0; y0 < sheet->h && ok; y0 += band) {
    int rows = std::min(band, sheet->h - y0);
    for (int y = 0; y < rows; ++y) {
      const uint8_t* src = &sheet->px[(size_t)(y0 + y) * sheet->w * 4];
      uint8_t* dst = &bits[(size_t)y * stride];
      if (gray) {
        for (int x = 0; x < sheet->w; ++x) dst[x] = src[x * 4];
      } else {
        for (int x = 0; x < sheet->w; ++x) {
          dst[x * 3] = src[x * 4 + 2];
          dst[x * 3 + 1] = src[x * 4 + 1];
          dst[x * 3 + 2] = src[x * 4];
        }
      }
    }
    bi.h.biHeight = -rows;  // de cima para baixo
    int dy0 = (int)std::lround((double)y0 * ph / sheet->h) - oy;
    int dy1 = (int)std::lround((double)(y0 + rows) * ph / sheet->h) - oy;
    if (StretchDIBits(dc, -ox, dy0, pw, dy1 - dy0, 0, 0, sheet->w, rows, bits.data(),
                      reinterpret_cast<BITMAPINFO*>(&bi), DIB_RGB_COLORS, SRCCOPY) == (int)GDI_ERROR)
      ok = false;
  }
  if (EndPage(dc) <= 0) ok = false;
  if (!ok) fl::set_error("A impressora não aceitou a página");
  ++job->pages;
  return ok ? 1 : 0;
}

int fl_print_end(FlPrintJob* job, int32_t abort) {
  if (!job) return 0;
  int ok = 1;
  if (job->dc) {
    if (abort)
      AbortDoc(job->dc);
    else if (EndDoc(job->dc) <= 0)
      ok = 0;
    DeleteDC(job->dc);
  }
  delete job;
  if (!ok) fl::set_error("Falha ao concluir o trabalho de impressão");
  return ok;
}

#else  // !_WIN32

char* fl_printers_list(void) { return fl::dup_cstr(""); }
int fl_printer_caps(const char*, FlPrinterCaps* caps) {
  if (caps) std::memset(caps, 0, sizeof *caps);
  fl::set_error("Impressoras instaladas só estão disponíveis no Windows");
  return 0;
}
int fl_print_properties(const char*, const uint8_t*, size_t, uint8_t** out, size_t* out_len) {
  if (out) *out = nullptr;
  if (out_len) *out_len = 0;
  fl::set_error("Disponível somente no Windows");
  return -1;
}
FlPrintJob* fl_print_begin(const char*, const char*, const FlPrintSettings*, const uint8_t*, size_t) {
  fl::set_error("Impressoras instaladas só estão disponíveis no Windows. Use uma impressora de rede (IP).");
  return nullptr;
}
int fl_print_page(FlPrintJob*, const FlImage*) { return 0; }
int fl_print_end(FlPrintJob* job, int32_t) {
  delete job;
  return 0;
}

#endif

}  // extern "C"
