// Tarjar (qpdf): remove de verdade o conteúdo sob as áreas marcadas — os
// glifos de texto (o resto da linha continua no lugar e selecionável), os
// pixels das imagens, desenhos inteiramente cobertos, anotações e campos —
// e desenha as tarjas por cima. Opcionalmente limpa o documento (metadados,
// anexos, JavaScript, estrutura, marcadores…).
//
// Posição dos glifos: matriz de texto × CTM, larguras de /Widths, /W (CID),
// Type3 (FontMatrix) e métricas AFM das 14 fontes padrão. Quando a largura de
// um glifo é desconhecida, o trecho inteiro que toca a tarja é removido.

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <map>
#include <memory>
#include <set>
#include <string>
#include <unordered_map>
#include <vector>

#include <qpdf/Buffer.hh>
#include <qpdf/QPDF.hh>
#include <qpdf/QPDFExc.hh>
#include <qpdf/QPDFObjectHandle.hh>
#include <qpdf/QPDFPageDocumentHelper.hh>
#include <qpdf/QPDFPageObjectHelper.hh>
#include <qpdf/QPDFWriter.hh>
#include <qpdf/QUtil.hh>

#include "base14.hpp"
#include "codec.hpp"
#include "common.hpp"
#include "filume_core.h"
#include "pdfium_bridge.hpp"
#include "pdfx.hpp"

namespace {

using QH = QPDFObjectHandle;
using fl::pdfx::remove_path;
using fl::pdfx::rename_path;

// ------------------------------------------------------------------ geometria

struct M {
  double a = 1, b = 0, c = 0, d = 1, e = 0, f = 0;
  // this aplicado primeiro, depois o
  M operator*(const M& o) const {
    return {a * o.a + b * o.c, a * o.b + b * o.d, c * o.a + d * o.c, c * o.b + d * o.d, e * o.a + f * o.c + o.e,
            e * o.b + f * o.d + o.f};
  }
  void apply(double x, double y, double& ox, double& oy) const {
    ox = a * x + c * y + e;
    oy = b * x + d * y + f;
  }
  bool invert(M& r) const {
    double det = a * d - b * c;
    if (std::fabs(det) < 1e-12) return false;
    r.a = d / det;
    r.b = -b / det;
    r.c = -c / det;
    r.d = a / det;
    r.e = -(r.a * e + r.c * f);
    r.f = -(r.b * e + r.d * f);
    return true;
  }
};

struct R {
  double x0 = 1e18, y0 = 1e18, x1 = -1e18, y1 = -1e18;
  bool empty() const { return x1 < x0 || y1 < y0; }
  void add(double x, double y) {
    x0 = std::min(x0, x);
    y0 = std::min(y0, y);
    x1 = std::max(x1, x);
    y1 = std::max(y1, y);
  }
  double area() const { return empty() ? 0 : (x1 - x0) * (y1 - y0); }
};

R transform(const R& r, const M& m) {
  R o;
  double x, y;
  m.apply(r.x0, r.y0, x, y), o.add(x, y);
  m.apply(r.x1, r.y0, x, y), o.add(x, y);
  m.apply(r.x0, r.y1, x, y), o.add(x, y);
  m.apply(r.x1, r.y1, x, y), o.add(x, y);
  return o;
}

double overlap(const R& a, const R& b) {
  double w = std::min(a.x1, b.x1) - std::max(a.x0, b.x0), h = std::min(a.y1, b.y1) - std::max(a.y0, b.y0);
  return (w > 0 && h > 0) ? w * h : 0;
}
bool touches(const R& a, const R& b) { return a.x0 <= b.x1 && b.x0 <= a.x1 && a.y0 <= b.y1 && b.y0 <= a.y1; }
bool contains(const R& r, double x, double y) { return x >= r.x0 && x <= r.x1 && y >= r.y0 && y <= r.y1; }

struct Areas {
  std::vector<R> rects;
  bool any_touch(const R& b) const {
    for (auto& r : rects)
      if (touches(r, b)) return true;
    return false;
  }
  bool point_in(double x, double y) const {
    for (auto& r : rects)
      if (contains(r, x, y)) return true;
    return false;
  }
  // `b` está inteiramente dentro da união das áreas?
  bool covers(const R& b) const {
    if (b.empty()) return false;
    std::vector<double> xs{b.x0, b.x1}, ys{b.y0, b.y1};
    for (auto& r : rects) {
      if (!touches(r, b)) continue;
      if (r.x0 > b.x0 && r.x0 < b.x1) xs.push_back(r.x0);
      if (r.x1 > b.x0 && r.x1 < b.x1) xs.push_back(r.x1);
      if (r.y0 > b.y0 && r.y0 < b.y1) ys.push_back(r.y0);
      if (r.y1 > b.y0 && r.y1 < b.y1) ys.push_back(r.y1);
    }
    std::sort(xs.begin(), xs.end());
    std::sort(ys.begin(), ys.end());
    for (size_t i = 0; i + 1 < xs.size(); ++i)
      for (size_t j = 0; j + 1 < ys.size(); ++j) {
        if (xs[i + 1] - xs[i] < 1e-9 || ys[j + 1] - ys[j] < 1e-9) continue;
        if (!point_in((xs[i] + xs[i + 1]) / 2, (ys[j] + ys[j + 1]) / 2)) return false;
      }
    return true;
  }
  // Glifo coberto o bastante para sair: centro dentro ou ≥ 30% da área.
  bool takes_glyph(const R& g) const {
    double cx = (g.x0 + g.x1) / 2, cy = (g.y0 + g.y1) / 2;
    if (point_in(cx, cy)) return true;
    double a = g.area();
    if (a <= 0) return false;
    for (auto& r : rects)
      if (overlap(r, g) >= 0.3 * a) return true;
    return false;
  }
};

std::string num(double v) {
  if (std::fabs(v) < 5e-5) return "0";
  char b[48];
  std::snprintf(b, sizeof b, "%.4f", v);
  std::string s(b);
  while (s.back() == '0') s.pop_back();
  if (s.back() == '.') s.pop_back();
  return s;
}

double numv(QH o, double def = 0) {
  if (o.isInteger()) return (double)o.getIntValue();
  if (o.isReal()) return o.getNumericValue();
  return def;
}

std::string hex_string(const std::string& bytes) {
  static const char* H = "0123456789ABCDEF";
  std::string s = "<";
  for (unsigned char c : bytes) {
    s += H[c >> 4];
    s += H[c & 15];
  }
  return s + ">";
}

// ------------------------------------------------------------------ fontes

struct Range {
  int n;  // bytes do código
  uint32_t lo, hi;
  uint32_t cid;  // para cidrange
};

struct Font {
  bool composite = false, vertical = false;
  bool measurable = true;  // larguras conhecidas
  double sx = 0.001;       // espaço do glifo -> espaço de texto
  double ascent = 0.8, descent = -0.2;
  // simples
  double w[256] = {};
  bool known[256] = {};
  // composta
  bool identity = true;
  std::vector<Range> codespace, cidranges;
  std::map<uint32_t, double> cw;
  double dw = 1000;

  struct Glyph {
    uint32_t code;
    int nbytes;
    double w;  // em unidades do glifo
    bool known;
  };
  void decode(const std::string& s, std::vector<Glyph>& out) const {
    out.clear();
    size_t i = 0;
    while (i < s.size()) {
      Glyph g{};
      if (!composite) {
        g.code = (unsigned char)s[i];
        g.nbytes = 1;
        g.known = known[g.code];
        g.w = g.known ? w[g.code] : 600;
      } else {
        int n = 0;
        uint32_t code = 0;
        if (identity) {
          n = i + 1 < s.size() ? 2 : 1;
        } else {
          for (int k = 1; k <= 4 && !n && i + k <= s.size(); ++k) {
            uint32_t c = 0;
            for (int j = 0; j < k; ++j) c = (c << 8) | (unsigned char)s[i + j];
            for (auto& r : codespace)
              if (r.n == k && c >= r.lo && c <= r.hi) {
                n = k;
                break;
              }
          }
          if (!n) n = 1;
        }
        for (int j = 0; j < n; ++j) code = (code << 8) | (unsigned char)s[i + j];
        g.code = code;
        g.nbytes = n;
        bool mapped = identity;
        uint32_t cid = code;
        if (!identity)
          for (auto& r : cidranges)
            if (r.n == n && code >= r.lo && code <= r.hi) {
              cid = r.cid + (code - r.lo);
              mapped = true;
              break;
            }
        auto it = cw.find(cid);
        g.w = it != cw.end() ? it->second : dw;
        g.known = mapped && measurable;
      }
      out.push_back(g);
      i += (size_t)g.nbytes;
    }
  }
};

// Nome base de uma fonte padrão (ou família equivalente) -> índice em kWidths
// (0..7), 8 Courier, 9 Symbol, 10 ZapfDingbats, -1 não é padrão.
int base14_index(std::string name) {
  auto plus = name.find('+');
  if (plus == 6) name = name.substr(7);
  std::string l = fl::lower(name);
  for (auto& c : l)
    if (c == ',' || c == ' ' || c == '_') c = '-';
  bool bold = l.find("bold") != std::string::npos || l.find("black") != std::string::npos;
  bool ital = l.find("italic") != std::string::npos || l.find("oblique") != std::string::npos;
  int style = (bold ? 1 : 0) + (ital ? 2 : 0);  // 0 normal 1 negrito 2 itálico 3 ambos
  static const int order[4] = {0, 1, 2, 3};
  if (l.rfind("helvetica", 0) == 0 || l.rfind("arial", 0) == 0) return order[style];
  if (l.rfind("times", 0) == 0) return 4 + order[style];
  if (l.rfind("courier", 0) == 0) return 8;
  if (l.rfind("symbol", 0) == 0) return 9;
  if (l.rfind("zapfdingbats", 0) == 0) return 10;
  return -1;
}

int glyph_index(const std::string& name) {
  static std::unordered_map<std::string, int> idx = [] {
    std::unordered_map<std::string, int> m;
    for (int i = 0; i < fl::base14::kNames; ++i) m[fl::base14::kGlyphNames[i]] = i;
    return m;
  }();
  auto it = idx.find(name);
  return it == idx.end() ? -1 : it->second;
}

void read_descriptor(QH fd, Font& f, double scale) {
  if (!fd.isDictionary()) return;
  double asc = numv(fd.getKey("/Ascent"), 0), desc = numv(fd.getKey("/Descent"), 0);
  if (asc > 0) f.ascent = asc * scale;
  if (desc < 0) f.descent = desc * scale;
}

std::vector<std::string> cmap_tokens(const std::string& s) {
  std::vector<std::string> t;
  size_t i = 0;
  while (i < s.size()) {
    char c = s[i];
    if (isspace((unsigned char)c)) {
      ++i;
    } else if (c == '%') {
      while (i < s.size() && s[i] != '\n' && s[i] != '\r') ++i;
    } else if (c == '<' && i + 1 < s.size() && s[i + 1] != '<') {
      size_t j = s.find('>', i);
      if (j == std::string::npos) break;
      std::string h;
      for (size_t k = i + 1; k < j; ++k)
        if (isxdigit((unsigned char)s[k])) h += s[k];
      t.push_back("<" + h);
      i = j + 1;
    } else if (c == '[' || c == ']') {
      t.push_back(std::string(1, c));
      ++i;
    } else {
      size_t j = i;
      while (j < s.size() && !isspace((unsigned char)s[j]) && s[j] != '<' && s[j] != '[' && s[j] != ']' && s[j] != '%')
        ++j;
      if (j == i) j = i + 1;
      t.push_back(s.substr(i, j - i));
      i = j;
    }
  }
  return t;
}

bool parse_cmap(const std::string& text, Font& f) {
  auto t = cmap_tokens(text);
  auto hexv = [](const std::string& h, int& n) {
    n = (int)(h.size() - 1 + 1) / 2;
    return (uint32_t)std::strtoul(h.c_str() + 1, nullptr, 16);
  };
  for (size_t i = 0; i < t.size(); ++i) {
    if (t[i] == "usecmap") {
      std::string base = i > 0 ? t[i - 1] : "";
      if (base != "/Identity-H") return false;
      f.codespace.push_back({2, 0, 0xFFFF, 0});
      f.cidranges.push_back({2, 0, 0xFFFF, 0});
    } else if (t[i] == "/WMode" && i + 1 < t.size() && t[i + 1] == "1") {
      f.vertical = true;
    } else if (t[i] == "begincodespacerange") {
      for (++i; i + 1 < t.size() && t[i] != "endcodespacerange"; i += 2) {
        int n1, n2;
        uint32_t lo = hexv(t[i], n1), hi = hexv(t[i + 1], n2);
        f.codespace.push_back({std::max(n1, 1), lo, hi, 0});
      }
    } else if (t[i] == "begincidrange") {
      for (++i; i + 2 < t.size() && t[i] != "endcidrange"; i += 3) {
        int n1, n2;
        uint32_t lo = hexv(t[i], n1), hi = hexv(t[i + 1], n2);
        f.cidranges.push_back({std::max(n1, 1), lo, hi, (uint32_t)std::strtoul(t[i + 2].c_str(), nullptr, 10)});
      }
    } else if (t[i] == "begincidchar") {
      for (++i; i + 1 < t.size() && t[i] != "endcidchar"; i += 2) {
        int n1;
        uint32_t c = hexv(t[i], n1);
        f.cidranges.push_back({std::max(n1, 1), c, c, (uint32_t)std::strtoul(t[i + 1].c_str(), nullptr, 10)});
      }
    }
  }
  return !f.codespace.empty();
}

std::shared_ptr<Font> load_font(QH fd) {
  auto f = std::make_shared<Font>();
  if (!fd.isDictionary()) {
    f->measurable = false;
    return f;
  }
  std::string sub = fd.getKey("/Subtype").isName() ? fd.getKey("/Subtype").getName() : "";
  if (sub == "/Type0") {
    f->composite = true;
    QH enc = fd.getKey("/Encoding");
    if (enc.isName()) {
      std::string e = enc.getName();
      if (e == "/Identity-H") {
        f->identity = true;
      } else if (e == "/Identity-V") {
        f->vertical = true;
      } else {
        f->identity = false;
        f->measurable = false;  // CMap predefinida sem tabela embutida
        f->codespace.push_back({2, 0, 0xFFFF, 0});
      }
    } else if (enc.isStream()) {
      f->identity = false;
      try {
        auto b = enc.getStreamData(qpdf_dl_generalized);
        std::string txt((const char*)b->getBuffer(), b->getSize());
        if (!parse_cmap(txt, *f)) f->measurable = false;
      } catch (...) {
        f->measurable = false;
      }
    } else {
      f->measurable = false;
    }
    QH desc = fd.getKey("/DescendantFonts");
    QH cid = desc.isArray() && desc.getArrayNItems() > 0 ? desc.getArrayItem(0) : QH();
    if (cid.isDictionary()) {
      f->dw = numv(cid.getKey("/DW"), 1000);
      QH W = cid.getKey("/W");
      if (W.isArray()) {
        int n = W.getArrayNItems();
        for (int i = 0; i < n;) {
          QH a = W.getArrayItem(i);
          if (!a.isNumber()) break;
          uint32_t c0 = (uint32_t)numv(a);
          if (i + 1 < n && W.getArrayItem(i + 1).isArray()) {
            QH ws = W.getArrayItem(i + 1);
            for (int k = 0; k < ws.getArrayNItems(); ++k) f->cw[c0 + k] = numv(ws.getArrayItem(k));
            i += 2;
          } else if (i + 2 < n) {
            uint32_t c1 = (uint32_t)numv(W.getArrayItem(i + 1));
            double w = numv(W.getArrayItem(i + 2));
            for (uint32_t c = c0; c <= c1 && c - c0 < 65536; ++c) f->cw[c] = w;
            i += 3;
          } else {
            break;
          }
        }
      }
      read_descriptor(cid.getKey("/FontDescriptor"), *f, 0.001);
    } else {
      f->measurable = false;
    }
    if (f->vertical) f->measurable = false;
    return f;
  }

  // fontes simples
  double scale = 0.001;
  if (sub == "/Type3") {
    QH fm = fd.getKey("/FontMatrix");
    if (fm.isArray() && fm.getArrayNItems() == 6) {
      f->sx = std::fabs(numv(fm.getArrayItem(0), 0.001));
      scale = std::fabs(numv(fm.getArrayItem(3), 0.001));
    }
    QH bb = fd.getKey("/FontBBox");
    if (bb.isArray() && bb.getArrayNItems() == 4) {
      double y0 = numv(bb.getArrayItem(1)) * scale, y1 = numv(bb.getArrayItem(3)) * scale;
      if (y1 > y0) {
        f->ascent = y1;
        f->descent = y0;
      }
    }
  }
  read_descriptor(fd.getKey("/FontDescriptor"), *f, scale);
  QH widths = fd.getKey("/Widths");
  if (widths.isArray()) {
    int first = (int)numv(fd.getKey("/FirstChar"), 0);
    QH fdesc = fd.getKey("/FontDescriptor");
    double missing = fdesc.isDictionary() ? numv(fdesc.getKey("/MissingWidth"), 0) : 0;
    for (int c = 0; c < 256; ++c) {
      f->w[c] = missing;
      f->known[c] = true;
    }
    for (int k = 0; k < widths.getArrayNItems(); ++k) {
      int c = first + k;
      if (c >= 0 && c < 256) f->w[c] = numv(widths.getArrayItem(k));
    }
    return f;
  }
  // sem /Widths: só as 14 fontes padrão têm larguras conhecidas
  std::string base = fd.getKey("/BaseFont").isName() ? fd.getKey("/BaseFont").getName().substr(1) : "";
  int bi = base14_index(base);
  if (bi < 0 || sub == "/Type3") {
    f->measurable = false;
    return f;
  }
  if (bi == 8) {
    for (int c = 0; c < 256; ++c) f->w[c] = 600, f->known[c] = true;
    f->ascent = 0.629, f->descent = -0.157;
    return f;
  }
  if (bi >= 9) {
    const uint16_t* t = bi == 9 ? fl::base14::kSymbol : fl::base14::kZapf;
    for (int c = 0; c < 256; ++c) f->w[c] = t[c], f->known[c] = t[c] > 0;
    return f;
  }
  // codificação: base + /Differences
  std::string names[256];
  int enc_id = 0;  // StandardEncoding
  QH enc = fd.getKey("/Encoding");
  QH base_enc = enc.isDictionary() ? enc.getKey("/BaseEncoding") : enc;
  if (base_enc.isName()) {
    if (base_enc.getName() == "/WinAnsiEncoding") enc_id = 1;
    if (base_enc.getName() == "/MacRomanEncoding") enc_id = 2;
  }
  for (int c = 0; c < 256; ++c) {
    uint16_t gi = fl::base14::kEncodings[enc_id][c];
    if (gi != 0xFFFF) names[c] = fl::base14::kGlyphNames[gi];
  }
  if (enc.isDictionary() && enc.getKey("/Differences").isArray()) {
    int code = 0;
    for (auto& it : enc.getKey("/Differences").aitems()) {
      if (it.isNumber())
        code = (int)numv(it);
      else if (it.isName() && code >= 0 && code < 256)
        names[code++] = it.getName().substr(1);
    }
  }
  for (int c = 0; c < 256; ++c) {
    int gi = names[c].empty() ? -1 : glyph_index(names[c]);
    uint16_t w = gi >= 0 ? fl::base14::kWidths[bi][gi] : 0;
    f->w[c] = w;
    f->known[c] = w > 0 || names[c] == "space";
  }
  bool times = bi >= 4;
  f->ascent = times ? 0.683 : 0.718;
  f->descent = times ? -0.217 : -0.207;
  return f;
}

// ------------------------------------------------------------------ imagens

int color_components(QH cs, QH resources) {
  if (cs.isName() && resources.isDictionary()) {
    QH r = resources.getKey("/ColorSpace");
    if (r.isDictionary() && r.hasKey(cs.getName())) cs = r.getKey(cs.getName());
  }
  if (cs.isName()) {
    std::string n = cs.getName();
    if (n == "/DeviceGray" || n == "/G" || n == "/CalGray") return 1;
    if (n == "/DeviceRGB" || n == "/RGB" || n == "/CalRGB") return 3;
    if (n == "/DeviceCMYK" || n == "/CMYK") return 4;
    if (n == "/Indexed" || n == "/I") return 1;
    return 0;
  }
  if (cs.isArray() && cs.getArrayNItems() > 0 && cs.getArrayItem(0).isName()) {
    std::string n = cs.getArrayItem(0).getName();
    if (n == "/Indexed" || n == "/I" || n == "/Separation") return 1;
    if (n == "/CalGray") return 1;
    if (n == "/CalRGB" || n == "/Lab") return 3;
    if (n == "/ICCBased" && cs.getArrayNItems() > 1) {
      QH s = cs.getArrayItem(1);
      return s.isStream() ? (int)numv(s.getDict().getKey("/N"), 0) : 0;
    }
    if (n == "/DeviceN" && cs.getArrayNItems() > 1 && cs.getArrayItem(1).isArray())
      return cs.getArrayItem(1).getArrayNItems();
  }
  return 0;
}

std::vector<std::string> filter_names(QH dict) {
  std::vector<std::string> v;
  QH f = dict.getKey("/Filter");
  if (f.isName()) v.push_back(f.getName());
  if (f.isArray())
    for (auto& x : f.aitems())
      if (x.isName()) v.push_back(x.getName());
  return v;
}

// Expande as abreviações de uma imagem inline num dicionário de XObject.
QH inline_to_dict(std::vector<QH> kv) {
  static const std::map<std::string, std::string> keys = {
      {"/BPC", "/BitsPerComponent"}, {"/CS", "/ColorSpace"}, {"/D", "/Decode"}, {"/DP", "/DecodeParms"},
      {"/F", "/Filter"},             {"/H", "/Height"},      {"/IM", "/ImageMask"}, {"/I", "/Interpolate"},
      {"/W", "/Width"},              {"/L", "/Length"}};
  static const std::map<std::string, std::string> vals = {
      {"/G", "/DeviceGray"},        {"/RGB", "/DeviceRGB"},     {"/CMYK", "/DeviceCMYK"},
      {"/I", "/Indexed"},           {"/AHx", "/ASCIIHexDecode"}, {"/A85", "/ASCII85Decode"},
      {"/LZW", "/LZWDecode"},       {"/Fl", "/FlateDecode"},     {"/RL", "/RunLengthDecode"},
      {"/CCF", "/CCITTFaxDecode"},  {"/DCT", "/DCTDecode"}};
  auto expand = [&](QH v) {
    if (v.isName() && vals.count(v.getName())) return QH::newName(vals.at(v.getName()));
    if (v.isArray()) {
      QH a = QH::newArray();
      for (auto& x : v.aitems()) a.appendItem(x.isName() && vals.count(x.getName()) ? QH::newName(vals.at(x.getName())) : x);
      return a;
    }
    return v;
  };
  QH d = QH::newDictionary();
  d.replaceKey("/Type", QH::newName("/XObject"));
  d.replaceKey("/Subtype", QH::newName("/Image"));
  for (size_t i = 0; i + 1 < kv.size(); i += 2) {
    if (!kv[i].isName()) continue;
    std::string k = kv[i].getName();
    if (keys.count(k)) k = keys.at(k);
    if (k == "/Length") continue;
    QH v = kv[i + 1];
    if (k == "/ColorSpace" || k == "/Filter") v = expand(v);
    d.replaceKey(k, v);
  }
  return d;
}

// ------------------------------------------------------------------ reescrita

struct Stats {
  FlRedactStats s{};
};

struct Doc {
  QPDF& q;
  const FlRedactOptions& o;
  std::string in_path;
  std::string password;
  int page_index = 0;
  FlRedactStats& st;
  std::map<QPDFObjGen, std::shared_ptr<Font>> fonts;
  int name_counter = 0;
  // imagens que só a pdfium sabe decodificar (pedidas por página)
  std::vector<std::string> pending_raw;
};

std::string fresh_name(Doc& d, QH dict, const char* prefix) {
  for (;;) {
    std::string n = std::string("/") + prefix + std::to_string(++d.name_counter);
    if (!dict.isDictionary() || !dict.hasKey(n)) return n;
  }
}

// Subdicionário privado de resources (cópia rasa, para não mexer em outros usos).
QH private_sub(QH res, const char* key) {
  QH sub = res.getKey(key);
  QH copy = sub.isDictionary() ? sub.shallowCopy() : QH::newDictionary();
  res.replaceKey(key, copy);
  return copy;
}

class Rewriter;

// Zera, na imagem, os pixels cujo centro cai numa área. `unit` leva o quadrado
// unitário da imagem para o espaço da página.
bool paint_pixels(std::vector<uint8_t>& data, int w, int h, int ncomp, int bpc, const M& unit, const Areas& areas) {
  M inv;
  if (!unit.invert(inv) || w <= 0 || h <= 0) return false;
  size_t row = ((size_t)w * ncomp * bpc + 7) / 8;
  if (data.size() < row * h) return false;
  double pw = std::hypot(unit.a, unit.b) / w, ph = std::hypot(unit.c, unit.d) / h;
  double pad = 0.75 * std::max(pw, ph);
  bool changed = false;
  for (auto& r0 : areas.rects) {
    R r{r0.x0 - pad, r0.y0 - pad, r0.x1 + pad, r0.y1 + pad};
    R u = transform(r, inv);  // em coordenadas do quadrado unitário
    int cx0 = std::max(0, (int)std::floor(u.x0 * w) - 1), cx1 = std::min(w - 1, (int)std::ceil(u.x1 * w) + 1);
    int ry0 = std::max(0, (int)std::floor((1 - u.y1) * h) - 1), ry1 = std::min(h - 1, (int)std::ceil((1 - u.y0) * h) + 1);
    for (int y = ry0; y <= ry1; ++y) {
      uint8_t* line = &data[(size_t)y * row];
      for (int x = cx0; x <= cx1; ++x) {
        double px, py;
        unit.apply((x + 0.5) / w, 1.0 - (y + 0.5) / h, px, py);
        if (!contains(r, px, py)) continue;
        changed = true;
        if (bpc == 8) {
          std::memset(line + (size_t)x * ncomp, 0, ncomp);
        } else if (bpc == 16) {
          std::memset(line + (size_t)x * ncomp * 2, 0, (size_t)ncomp * 2);
        } else {
          size_t bit0 = (size_t)x * ncomp * bpc, nbits = (size_t)ncomp * bpc;
          for (size_t b = bit0; b < bit0 + nbits; ++b) line[b >> 3] &= (uint8_t) ~(0x80 >> (b & 7));
        }
      }
    }
  }
  return changed;
}

enum class ImgResult { Unchanged, Replaced, Remove };

// Tarja uma imagem; devolve a nova imagem em `out` (ou pede para removê-la).
ImgResult redact_image(Doc& d, QH img, QH resources, const M& ctm, const Areas& areas, QH& out, int depth = 0) {
  QH dict = img.getDict();
  int w = (int)numv(dict.getKey("/Width")), h = (int)numv(dict.getKey("/Height"));
  bool mask = dict.getKey("/ImageMask").isBool() && dict.getKey("/ImageMask").getBoolValue();
  int bpc = mask ? 1 : (int)numv(dict.getKey("/BitsPerComponent"), 8);
  int nc = mask ? 1 : color_components(dict.getKey("/ColorSpace"), resources);
  auto filters = filter_names(dict);
  bool dct = !filters.empty() && filters.back() == "/DCTDecode";
  std::vector<uint8_t> px;
  bool decoded = false;
  if (nc > 0 && w > 0 && h > 0) {
    try {
      auto b = img.getStreamData(qpdf_dl_all);
      px.assign(b->getBuffer(), b->getBuffer() + b->getSize());
      decoded = true;
    } catch (...) {
    }
  }
  QH nd = dict.shallowCopy();
  nd.removeKey("/Length");
  nd.removeKey("/DecodeParms");
  std::string enc;
  if (decoded) {
    if (!paint_pixels(px, w, h, nc, bpc, ctm, areas)) return ImgResult::Unchanged;
    if (dct && bpc == 8 && (nc == 1 || nc == 3) && !dict.hasKey("/Decode") && fl::codec::jpeg(px.data(), w, h, nc, 92, enc)) {
      nd.replaceKey("/Filter", QH::newName("/DCTDecode"));
    } else {
      if (!fl::codec::deflate(px.data(), px.size(), enc)) return ImgResult::Remove;
      nd.replaceKey("/Filter", QH::newName("/FlateDecode"));
    }
  } else {
    // JBIG2, JPX, CCITT…: a pdfium decodifica
    std::vector<fl::RawBitmap> bm;
    std::string raw;
    try {
      auto b = img.getRawStreamData();
      raw.assign((const char*)b->getBuffer(), b->getSize());
    } catch (...) {
      return ImgResult::Remove;
    }
    if (!fl::pdfium_decode_images(d.in_path, d.password.c_str(), d.page_index, {raw}, bm) || bm[0].px.empty())
      return ImgResult::Remove;
    fl::RawBitmap& r = bm[0];
    if (!paint_pixels(r.px, r.w, r.h, r.ch, 8, ctm, areas)) return ImgResult::Unchanged;
    nd.removeKey("/Decode");
    nd.removeKey("/JBIG2Globals");
    nd.replaceKey("/Width", QH::newInteger(r.w));
    nd.replaceKey("/Height", QH::newInteger(r.h));
    if (bpc == 1 && !mask) {
      // digitalização em P&B: continua 1 bit (CCITT G4)
      std::vector<uint8_t> black((size_t)r.w * r.h);
      for (size_t i = 0; i < black.size(); ++i) {
        int g = r.ch == 1 ? r.px[i] : (r.px[i * 3] + r.px[i * 3 + 1] + r.px[i * 3 + 2]) / 3;
        black[i] = g < 128;
      }
      enc = fl::codec::ccitt(black, r.w, r.h);
      nd.replaceKey("/Filter", QH::newName("/CCITTFaxDecode"));
      QH parms = QH::newDictionary();
      parms.replaceKey("/K", QH::newInteger(-1));
      parms.replaceKey("/Columns", QH::newInteger(r.w));
      parms.replaceKey("/Rows", QH::newInteger(r.h));
      parms.replaceKey("/BlackIs1", QH::newBool(false));
      nd.replaceKey("/DecodeParms", parms);
      nd.replaceKey("/ColorSpace", QH::newName("/DeviceGray"));
      nd.replaceKey("/BitsPerComponent", QH::newInteger(1));
    } else if (mask) {
      // máscara: 1 bit, 0 = pinta (o bitmap da pdfium vem com a tinta escura)
      size_t row = ((size_t)r.w + 7) / 8;
      std::vector<uint8_t> bits(row * r.h, 0xFF);
      for (int y = 0; y < r.h; ++y)
        for (int x = 0; x < r.w; ++x) {
          size_t i = (size_t)y * r.w + x;
          int g = r.ch == 1 ? r.px[i] : (r.px[i * 3] + r.px[i * 3 + 1] + r.px[i * 3 + 2]) / 3;
          if (g < 128) bits[(size_t)y * row + x / 8] &= (uint8_t) ~(0x80 >> (x & 7));
        }
      if (!fl::codec::deflate(bits.data(), bits.size(), enc)) return ImgResult::Remove;
      nd.replaceKey("/Filter", QH::newName("/FlateDecode"));
      nd.removeKey("/ColorSpace");
      nd.removeKey("/BitsPerComponent");
    } else {
      if (!fl::codec::deflate(r.px.data(), r.px.size(), enc)) return ImgResult::Remove;
      nd.replaceKey("/Filter", QH::newName("/FlateDecode"));
      nd.replaceKey("/ColorSpace", QH::newName(r.ch == 1 ? "/DeviceGray" : "/DeviceRGB"));
      nd.replaceKey("/BitsPerComponent", QH::newInteger(8));
    }
  }
  // máscaras suaves/de recorte também revelam formas: zera a mesma região
  for (const char* mk : {"/SMask", "/Mask"}) {
    QH m = dict.getKey(mk);
    if (!m.isStream() || depth > 0) continue;
    QH nm;
    ImgResult rr = redact_image(d, m, resources, ctm, areas, nm, depth + 1);
    if (rr == ImgResult::Replaced) nd.replaceKey(mk, nm);
    if (rr == ImgResult::Remove) nd.removeKey(mk);
  }
  out = d.q.newStream();
  out.replaceDict(nd);
  // dados já codificados: o filtro vai junto para o qpdf não tratá-los como crus
  out.replaceStreamData(enc, nd.getKey("/Filter"), nd.hasKey("/DecodeParms") ? nd.getKey("/DecodeParms") : QH::newNull());
  return ImgResult::Replaced;
}

struct GState {
  M ctm;
  std::shared_ptr<Font> font;
  double fs = 0, tc = 0, tw = 0, th = 1, tl = 0, ts = 0;
};

class Rewriter : public QPDFObjectHandle::ParserCallbacks {
 public:
  Rewriter(Doc& d, QH resources, const M& ctm, const Areas& areas, int depth)
      : d_(d), res_(resources), areas_(areas), depth_(depth) {
    gs_.ctm = ctm;
  }
  bool changed = false;
  std::string result() {
    flush_path(true);
    std::string s;
    for (auto& c : out_) s += c;
    return s;
  }

  void handleObject(QH obj) override {
    if (obj.isOperator())
      op(obj.getOperatorValue());
    else
      args_.push_back(obj);
  }
  void handleEOF() override {}

 private:
  Doc& d_;
  QH res_;
  const Areas& areas_;
  int depth_;
  GState gs_;
  std::vector<GState> stack_;
  M tm_, tlm_;
  std::vector<QH> args_;
  std::vector<std::string> out_;
  // caminho em construção
  std::string path_;
  R path_box_;
  bool clip_pending_ = false;
  // conteúdo marcado com texto alternativo (/ActualText…)
  struct Marked {
    size_t chunk;
    bool dirty;
    QH dict;
    std::string tag;
  };
  std::vector<Marked> marked_;
  std::vector<QH> bi_;

  void emit(const std::string& s) { out_.push_back(s); }
  std::string args_text() {
    std::string s;
    for (auto& a : args_) s += a.unparse() + " ";
    return s;
  }
  void emit_op(const std::string& op) { emit(args_text() + op + "\n"); }

  double arg(size_t i) { return i < args_.size() ? numv(args_[i]) : 0; }

  void flush_path(bool keep) {
    if (!path_.empty() && keep) emit(path_);
    path_.clear();
    path_box_ = R{};
    clip_pending_ = false;
  }
  void path_point(double x, double y) {
    double px, py;
    gs_.ctm.apply(x, y, px, py);
    path_box_.add(px, py);
  }

  QH lookup(const char* cat, const std::string& name) {
    QH c = res_.isDictionary() ? res_.getKey(cat) : QH();
    return c.isDictionary() ? c.getKey(name) : QH();
  }

  void op(const std::string& op) {
    if (!bi_.empty() || op == "BI") {
      inline_image(op);
      args_.clear();
      return;
    }
    static const std::set<std::string> path_ops = {"m", "l", "c", "v", "y", "h", "re"};
    static const std::set<std::string> paint_ops = {"S", "s", "f", "F", "f*", "B", "B*", "b", "b*", "n"};
    if (path_ops.count(op)) {
      if (op == "re" && args_.size() >= 4) {
        double x = arg(0), y = arg(1), w = arg(2), h = arg(3);
        path_point(x, y), path_point(x + w, y), path_point(x, y + h), path_point(x + w, y + h);
      } else {
        for (size_t i = 0; i + 1 < args_.size(); i += 2) path_point(arg(i), arg(i + 1));
      }
      path_ += args_text() + op + "\n";
      args_.clear();
      return;
    }
    if (op == "W" || op == "W*") {
      path_ += op + "\n";
      clip_pending_ = true;
      args_.clear();
      return;
    }
    if (paint_ops.count(op)) {
      bool drop = false;
      if (!clip_pending_ && op != "n" && !path_box_.empty()) {
        if (areas_.covers(path_box_))
          drop = true;
        else if (d_.o.remove_vectors && areas_.any_touch(path_box_))
          drop = true;
      }
      if (drop) {
        ++d_.st.paths_removed;
        changed = true;
        flush_path(false);
      } else {
        path_ += op + "\n";
        flush_path(true);
      }
      args_.clear();
      return;
    }
    if (!path_.empty()) flush_path(true);  // conteúdo malformado: preserva

    if (op == "q") {
      stack_.push_back(gs_);
    } else if (op == "Q") {
      if (!stack_.empty()) gs_ = stack_.back(), stack_.pop_back();
    } else if (op == "cm" && args_.size() == 6) {
      M m{arg(0), arg(1), arg(2), arg(3), arg(4), arg(5)};
      gs_.ctm = m * gs_.ctm;
    } else if (op == "BT") {
      tm_ = tlm_ = M{};
    } else if (op == "Tf" && args_.size() == 2) {
      gs_.fs = arg(1);
      gs_.font = font_for(args_[0]);
    } else if (op == "Tc") {
      gs_.tc = arg(0);
    } else if (op == "Tw") {
      gs_.tw = arg(0);
    } else if (op == "Tz") {
      gs_.th = arg(0) / 100.0;
    } else if (op == "TL") {
      gs_.tl = arg(0);
    } else if (op == "Ts") {
      gs_.ts = arg(0);
    } else if (op == "Td" || op == "TD") {
      if (op == "TD") gs_.tl = -arg(1);
      tlm_ = M{1, 0, 0, 1, arg(0), arg(1)} * tlm_;
      tm_ = tlm_;
    } else if (op == "Tm" && args_.size() == 6) {
      tlm_ = tm_ = M{arg(0), arg(1), arg(2), arg(3), arg(4), arg(5)};
    } else if (op == "T*") {
      next_line();
    } else if (op == "Tj" || op == "TJ" || op == "'" || op == "\"") {
      show(op);
      args_.clear();
      return;
    } else if (op == "Do" && args_.size() == 1 && args_[0].isName()) {
      if (xobject(args_[0].getName())) {
        args_.clear();
        return;
      }
    } else if (op == "BDC" || op == "BMC") {
      Marked mk{out_.size(), false, QH(), op};
      if (op == "BDC" && args_.size() == 2 && args_[1].isDictionary()) mk.dict = args_[1];
      marked_.push_back(mk);
    } else if (op == "EMC") {
      if (!marked_.empty()) {
        Marked mk = marked_.back();
        marked_.pop_back();
        if (mk.dirty && mk.dict.isDictionary() && mk.chunk < out_.size()) {
          QH nd = mk.dict.shallowCopy();
          for (const char* k : {"/ActualText", "/Alt", "/E"}) nd.removeKey(k);
          // reconstrói "tag dict BDC"
          std::string chunk = out_[mk.chunk];
          auto sp = chunk.find(' ');
          out_[mk.chunk] = chunk.substr(0, sp) + " " + nd.unparse() + " BDC\n";
        }
      }
    }
    emit_op(op);
    args_.clear();
  }

  void next_line() {
    tlm_ = M{1, 0, 0, 1, 0, -gs_.tl} * tlm_;
    tm_ = tlm_;
  }

  std::shared_ptr<Font> font_for(QH name) {
    if (!name.isName()) return nullptr;
    QH fd = lookup("/Font", name.getName());
    if (fd.isIndirect()) {
      auto it = d_.fonts.find(fd.getObjGen());
      if (it != d_.fonts.end()) return it->second;
      auto f = load_font(fd);
      d_.fonts[fd.getObjGen()] = f;
      return f;
    }
    return load_font(fd);
  }

  // Exibição de texto: remove os glifos sob as tarjas, trocando-os por
  // deslocamentos no TJ para que o resto da linha fique no mesmo lugar.
  void show(const std::string& op) {
    std::string prefix;
    QH items;
    if (op == "'") {
      next_line();
      prefix = "T*\n";
      items = QH::newArray();
      if (!args_.empty()) items.appendItem(args_.back());
    } else if (op == "\"") {
      gs_.tw = arg(0);
      gs_.tc = arg(1);
      next_line();
      prefix = num(gs_.tw) + " Tw " + num(gs_.tc) + " Tc T*\n";
      items = QH::newArray();
      if (args_.size() >= 3) items.appendItem(args_[2]);
    } else if (op == "TJ") {
      items = !args_.empty() && args_[0].isArray() ? args_[0] : QH::newArray();
    } else {
      items = QH::newArray();
      if (!args_.empty()) items.appendItem(args_[0]);
    }
    std::string original = args_text() + op + "\n";

    Font fallback;
    fallback.measurable = false;
    const Font& f = gs_.font ? *gs_.font : fallback;
    double fs = gs_.fs, th = gs_.th;
    // 1ª passada: posição de cada glifo
    struct G {
      std::string bytes;
      double adv;
      bool take, known;
    };
    struct Item {
      bool is_num;
      double n;
      std::vector<G> glyphs;
    };
    std::vector<Item> list;
    M tm = tm_;
    bool any_take = false, uncertain_touch = false;
    R op_box;
    std::vector<Font::Glyph> gl;
    for (auto& it : items.aitems()) {
      if (it.isNumber()) {
        double n = numv(it);
        list.push_back({true, n, {}});
        tm = M{1, 0, 0, 1, -n / 1000.0 * fs * th, 0} * tm;
        continue;
      }
      if (!it.isString()) continue;
      std::string s = it.getStringValue();
      Item item{false, 0, {}};
      f.decode(s, gl);
      size_t pos = 0;
      for (auto& g : gl) {
        double w0 = g.w * f.sx;
        bool space = g.nbytes == 1 && g.code == 32;
        double adv = (w0 * fs + gs_.tc + (space ? gs_.tw : 0)) * th;
        M trm = M{fs * th, 0, 0, fs, 0, gs_.ts} * tm * gs_.ctm;
        R box{0, f.descent, std::max(w0, 0.05), f.ascent};
        R pb = transform(box, trm);
        op_box.add(pb.x0, pb.y0), op_box.add(pb.x1, pb.y1);
        bool known = g.known && f.measurable;
        bool take = areas_.takes_glyph(pb);
        if (!known && areas_.any_touch(pb)) uncertain_touch = true;
        any_take = any_take || take;
        item.glyphs.push_back({s.substr(pos, (size_t)g.nbytes), adv, take, known});
        pos += (size_t)g.nbytes;
        tm = M{1, 0, 0, 1, adv, 0} * tm;
      }
      list.push_back(std::move(item));
    }
    tm_ = tm;
    if (uncertain_touch) {
      // larguras desconhecidas: o trecho inteiro sai
      for (auto& it : list)
        for (auto& g : it.glyphs) g.take = true;
      any_take = true;
      ++d_.st.text_ops;
    }
    if (!any_take) {
      emit(original);
      return;
    }
    changed = true;
    for (auto& m : marked_) m.dirty = true;
    // 2ª passada: TJ novo
    std::string arr = "[";
    std::string run;
    double pending = 0;
    bool has_pending = false;
    auto flush_run = [&]() {
      if (!run.empty()) arr += hex_string(run) + " ";
      run.clear();
    };
    auto flush_num = [&]() {
      if (has_pending && std::fabs(pending) > 1e-6) arr += num(pending) + " ";
      pending = 0;
      has_pending = false;
    };
    double k = (std::fabs(fs * th) > 1e-9) ? 1000.0 / (fs * th) : 0;
    for (auto& it : list) {
      if (it.is_num) {
        flush_run();
        pending += it.n;
        has_pending = true;
        continue;
      }
      for (auto& g : it.glyphs) {
        if (g.take) {
          ++d_.st.glyphs;
          flush_run();
          pending += -g.adv * k;
          has_pending = true;
        } else {
          flush_num();
          run += g.bytes;
        }
      }
      // fronteira entre strings do TJ original: mantém o kerning de cada uma
      flush_run();
    }
    flush_run();
    flush_num();
    arr += "] TJ\n";
    emit(prefix + arr);
  }

  void inline_image(const std::string& op) {
    if (op == "BI") {
      bi_.clear();
      bi_.push_back(QH::newNull());  // marcador
      return;
    }
    if (op == "ID") {
      for (auto& a : args_) bi_.push_back(a);
      return;
    }
    if (op == "EI") {
      std::string data = !args_.empty() && args_.back().isInlineImage() ? args_.back().getInlineImageValue() : "";
      std::vector<QH> kv(bi_.begin() + 1, bi_.end());
      bi_.clear();
      std::string orig = "BI\n";
      for (auto& x : kv) orig += x.unparse() + " ";
      orig += "ID " + data + "EI\n";
      R box = transform(R{0, 0, 1, 1}, gs_.ctm);
      if (!areas_.any_touch(box)) {
        emit(orig);
        return;
      }
      changed = true;
      if (areas_.covers(box)) {
        ++d_.st.images_removed;
        return;
      }
      // vira XObject para ser tarjada como as demais
      while (!data.empty() && (data.back() == '\n' || data.back() == '\r')) data.pop_back();
      QH img = d_.q.newStream();
      img.replaceDict(inline_to_dict(kv));
      img.replaceStreamData(data, img.getDict().getKey("/Filter"), img.getDict().getKey("/DecodeParms"));
      QH out;
      ImgResult r = redact_image(d_, img, res_, gs_.ctm, areas_, out);
      if (r == ImgResult::Remove) {
        ++d_.st.images_removed;
        return;
      }
      QH xo = private_sub(res_, "/XObject");
      std::string name = fresh_name(d_, xo, "FlRdI");
      xo.replaceKey(name, r == ImgResult::Replaced ? out : img);
      if (r == ImgResult::Replaced) ++d_.st.images_edited;
      emit(name + " Do\n");
    }
  }

  // true = já tratado (emitido ou removido)
  bool xobject(const std::string& name) {
    QH x = lookup("/XObject", name);
    if (!x.isStream()) return false;
    QH dict = x.getDict();
    std::string sub = dict.getKey("/Subtype").isName() ? dict.getKey("/Subtype").getName() : "";
    if (sub == "/Image") {
      R box = transform(R{0, 0, 1, 1}, gs_.ctm);
      if (!areas_.any_touch(box)) return false;
      if (areas_.covers(box)) {
        ++d_.st.images_removed;
        changed = true;
        return true;
      }
      QH out;
      ImgResult r = redact_image(d_, x, res_, gs_.ctm, areas_, out);
      if (r == ImgResult::Unchanged) return false;
      changed = true;
      if (r == ImgResult::Remove) {
        ++d_.st.images_removed;
        return true;
      }
      ++d_.st.images_edited;
      QH xo = private_sub(res_, "/XObject");
      std::string nn = fresh_name(d_, xo, "FlRdI");
      xo.replaceKey(nn, out);
      emit(nn + " Do\n");
      return true;
    }
    if (sub == "/Form" && depth_ < 12) {
      M fm;
      QH mm = dict.getKey("/Matrix");
      if (mm.isArray() && mm.getArrayNItems() == 6)
        fm = M{numv(mm.getArrayItem(0)), numv(mm.getArrayItem(1)), numv(mm.getArrayItem(2)),
               numv(mm.getArrayItem(3)), numv(mm.getArrayItem(4)), numv(mm.getArrayItem(5))};
      M ctm = fm * gs_.ctm;
      QH bb = dict.getKey("/BBox");
      R box{-1e9, -1e9, 1e9, 1e9};
      if (bb.isArray() && bb.getArrayNItems() == 4) {
        R b0;
        b0.add(numv(bb.getArrayItem(0)), numv(bb.getArrayItem(1)));
        b0.add(numv(bb.getArrayItem(2)), numv(bb.getArrayItem(3)));
        box = transform(b0, ctm);
      }
      if (!areas_.any_touch(box)) return false;
      if (areas_.covers(box)) {
        changed = true;
        ++d_.st.paths_removed;
        return true;
      }
      QH fres = dict.getKey("/Resources");
      QH res = fres.isDictionary() ? fres.shallowCopy() : (res_.isDictionary() ? res_.shallowCopy() : QH::newDictionary());
      Rewriter rw(d_, res, ctm, areas_, depth_ + 1);
      QH::parseContentStream(x, &rw);
      std::string content = rw.result();
      if (!rw.changed) return false;
      changed = true;
      QH nf = x.copyStream();
      nf.replaceStreamData(content, QH::newNull(), QH::newNull());
      nf.getDict().replaceKey("/Resources", res);
      QH xo = private_sub(res_, "/XObject");
      std::string nn = fresh_name(d_, xo, "FlRdF");
      xo.replaceKey(nn, nf);
      emit(nn + " Do\n");
      return true;
    }
    return false;
  }
};

// ------------------------------------------------------------------ tarjas

// UTF-8 -> WinAnsi (o que não existe vira '?').
std::string to_winansi(const std::string& utf8) {
  std::string out;
  std::string tmp;
  if (QUtil::utf8_to_win_ansi(utf8, tmp, '?')) return tmp;
  return tmp.empty() ? utf8 : tmp;
}

double helvb_width(const std::string& s) {
  double w = 0;
  for (unsigned char c : s) {
    uint16_t gi = fl::base14::kEncodings[1][c];
    w += gi == 0xFFFF ? 500 : fl::base14::kWidths[1][gi];
  }
  return w / 1000.0;
}

std::string rgb(uint32_t c, bool stroke) {
  double r = ((c >> 16) & 255) / 255.0, g = ((c >> 8) & 255) / 255.0, b = (c & 255) / 255.0;
  return num(r) + " " + num(g) + " " + num(b) + (stroke ? " RG\n" : " rg\n");
}

std::string draw_boxes(const std::vector<R>& rects, const FlRedactOptions& o, int rotate, bool& need_font) {
  std::string s;
  std::string label = o.label && *o.label ? to_winansi(o.label) : "";
  for (auto& r : rects) {
    double w = r.x1 - r.x0, h = r.y1 - r.y0;
    if (w <= 0 || h <= 0) continue;
    bool contained = false;  // já coberta por outra tarja: não redesenha
    for (auto& o2 : rects)
      if (&o2 != &r && o2.x0 <= r.x0 && o2.y0 <= r.y0 && o2.x1 >= r.x1 && o2.y1 >= r.y1 &&
          (o2.area() > r.area() || &o2 < &r))
        contained = true;
    if (contained) continue;
    s += "q\n" + rgb(o.fill_rgb, false) + num(r.x0) + " " + num(r.y0) + " " + num(w) + " " + num(h) + " re f\n";
    if (o.pattern == FL_REDACT_HATCH || o.pattern == FL_REDACT_CROSS) {
      s += "q " + num(r.x0) + " " + num(r.y0) + " " + num(w) + " " + num(h) + " re W n\n";
      s += rgb(o.ink_rgb, true) + "0.9 w\n";
      double step = 6, span = w + h;
      for (double t = 0; t <= span; t += step) {
        // linhas a 45° (e -45° no xadrez)
        s += num(r.x0 + t - h) + " " + num(r.y0) + " m " + num(r.x0 + t) + " " + num(r.y1) + " l S\n";
        if (o.pattern == FL_REDACT_CROSS)
          s += num(r.x0 + t - h) + " " + num(r.y1) + " m " + num(r.x0 + t) + " " + num(r.y0) + " l S\n";
      }
      s += "Q\n";
    }
    if (o.border) {
      double bw = 1.2;
      s += rgb(o.ink_rgb, true) + num(bw) + " w " + num(r.x0 + bw / 2) + " " + num(r.y0 + bw / 2) + " " +
           num(w - bw) + " " + num(h - bw) + " re S\n";
    }
    if (!label.empty()) {
      bool vertical = rotate == 90 || rotate == 270;
      double bw = vertical ? h : w, bh = vertical ? w : h;
      double unit = helvb_width(label);
      double size = std::min(bh * 0.62, 14.0);
      if (unit * size > bw * 0.9) size = bw * 0.9 / std::max(unit, 1e-6);
      if (size >= 4) {
        need_font = true;
        double tw = unit * size;
        double cx = (r.x0 + r.x1) / 2, cy = (r.y0 + r.y1) / 2;
        double rad = rotate * 3.14159265358979323846 / 180.0, cs = std::cos(rad), sn = std::sin(rad);
        // ponto inicial: centro - R·(tw/2, 0.35·size)
        double ox = -tw / 2, oy = -0.35 * size;
        double x = cx + ox * cs - oy * sn, y = cy + ox * sn + oy * cs;
        if (o.pattern == FL_REDACT_HATCH || o.pattern == FL_REDACT_CROSS) {
          // placa lisa atrás do rótulo para ele ficar legível sobre as linhas
          double pw = tw + size * 0.8, ph = size * 1.3;
          double hx = vertical ? ph / 2 : pw / 2, hy = vertical ? pw / 2 : ph / 2;
          s += rgb(o.fill_rgb, false) + num(cx - hx) + " " + num(cy - hy) + " " + num(2 * hx) + " " + num(2 * hy) + " re f\n";
        }
        s += "BT\n" + rgb(o.ink_rgb, false) + "/FlRdHelv " + num(size) + " Tf\n" + num(cs) + " " + num(sn) + " " +
             num(-sn) + " " + num(cs) + " " + num(x) + " " + num(y) + " Tm\n" + hex_string(label) + " Tj\nET\n";
      }
    }
    s += "Q\n";
  }
  return s;
}

// ------------------------------------------------------------------ limpeza

std::string lower_utf8(std::string s) {
  for (auto& c : s)
    if (c >= 'A' && c <= 'Z') c = (char)(c - 'A' + 'a');
  return s;
}

// Troca, numa string UTF-8, as ocorrências dos termos por "█".
bool scrub_text(std::string& s, const std::vector<std::string>& terms) {
  bool changed = false;
  for (auto& t : terms) {
    if (t.empty()) continue;
    std::string lt = lower_utf8(t);
    for (;;) {
      std::string ls = lower_utf8(s);
      auto p = ls.find(lt);
      if (p == std::string::npos) break;
      s.replace(p, t.size(), "\xE2\x96\x88\xE2\x96\x88\xE2\x96\x88");
      changed = true;
    }
  }
  return changed;
}

int scrub_string_key(QH dict, const char* key, const std::vector<std::string>& terms) {
  QH v = dict.getKey(key);
  if (!v.isString()) return 0;
  std::string s = v.getUTF8Value();
  if (!scrub_text(s, terms)) return 0;
  dict.replaceKey(key, QH::newUnicodeString(s));
  return 1;
}

int scrub_outlines(QH node, const std::vector<std::string>& terms, int depth = 0) {
  int n = 0;
  std::set<QPDFObjGen> seen;
  for (QH it = node.getKey("/First"); it.isDictionary() && depth < 64; it = it.getKey("/Next")) {
    if (it.isIndirect() && !seen.insert(it.getObjGen()).second) break;
    n += scrub_string_key(it, "/Title", terms);
    n += scrub_outlines(it, terms, depth + 1);
  }
  return n;
}

bool is_js_action(QH a) {
  if (!a.isDictionary()) return false;
  QH s = a.getKey("/S");
  if (!s.isName()) return false;
  std::string n = s.getName();
  return n == "/JavaScript" || n == "/Launch" || n == "/SubmitForm" || n == "/ImportData" || n == "/Rendition";
}

void remove_from_fields(QH fields, const std::set<QPDFObjGen>& gone, int& removed, int depth = 0) {
  if (!fields.isArray() || depth > 32) return;
  for (int i = fields.getArrayNItems() - 1; i >= 0; --i) {
    QH f = fields.getArrayItem(i);
    if (f.isIndirect() && gone.count(f.getObjGen())) {
      fields.eraseItem(i);
      ++removed;
      continue;
    }
    QH kids = f.isDictionary() ? f.getKey("/Kids") : QH();
    if (kids.isArray()) {
      remove_from_fields(kids, gone, removed, depth + 1);
      if (kids.getArrayNItems() == 0) fields.eraseItem(i);
    }
  }
}

struct Reporter : QPDFWriter::ProgressReporter {
  FlCompressProgress cb;
  void* user;
  Reporter(FlCompressProgress c, void* u) : cb(c), user(u) {}
  void reportProgress(int pct) override {
    if (cb) cb(user, 0.8f + 0.2f * pct / 100.f, 3, pct, 100);
  }
};

}  // namespace

extern "C" int fl_pdf_redact(const char* in, const char* password, const char* out, const FlRedactOptions* o,
                             FlRedactStats* stats, FlCompressProgress progress, void* user) {
  fl::clear_error();
  if (!in || !out || !o) {
    fl::set_error("Parâmetros inválidos");
    return 0;
  }
  auto report = [&](float f, int stage, int a, int b) {
    if (progress) progress(user, f, stage, a, b);
  };
  FlRedactStats st{};
  std::string tmp = std::string(out) + ".fipdf-tmp";
  std::vector<std::string> terms;
  for (int i = 0; i < o->term_count; ++i)
    if (o->terms && o->terms[i] && *o->terms[i]) terms.emplace_back(o->terms[i]);
  try {
    QPDF q;
    q.setSuppressWarnings(true);
    q.processFile(in, password && *password ? password : nullptr);
    fl::sanitize_page_tree(q);
    if (q.isEncrypted() && !q.ownerPasswordMatched() && !q.allowModifyOther()) {
      fl::set_error("Este PDF não permite edição: informe a senha de permissões (Proteger PDF → Desbloquear)");
      return 0;
    }
    q.pushInheritedAttributesToPage();
    std::vector<QH> pages = q.getAllPages();
    std::map<int, Areas> by_page;
    for (int i = 0; i < o->rect_count; ++i) {
      const FlRedactRect& r = o->rects[i];
      if (r.page < 0 || r.page >= (int)pages.size()) continue;
      R rr;
      rr.add(r.x0, r.y0);
      rr.add(r.x1, r.y1);
      if (rr.area() <= 0) continue;
      by_page[r.page].rects.push_back(rr);
      ++st.rects;
    }
    Doc d{q, *o, in, password ? password : "", 0, st, {}, 0, {}};
    std::set<QPDFObjGen> removed_widgets;
    int done = 0;
    for (auto& [pi, areas] : by_page) {
      report(0.8f * done / std::max<size_t>(by_page.size(), 1), 2, ++done, (int)by_page.size());
      QH page = pages[pi];
      d.page_index = pi;
      QH res = page.getKey("/Resources");
      res = res.isDictionary() ? res.shallowCopy() : QH::newDictionary();
      page.replaceKey("/Resources", res);
      Rewriter rw(d, res, M{}, areas, 0);
      QPDFPageObjectHelper ph(page);
      ph.parseContents(&rw);
      std::string body = rw.result();
      // tarjas (limitadas à MediaBox)
      QH mb = page.getKey("/MediaBox");
      R media{-1e9, -1e9, 1e9, 1e9};
      if (mb.isArray() && mb.getArrayNItems() == 4) {
        media = R{};
        media.add(numv(mb.getArrayItem(0)), numv(mb.getArrayItem(1)));
        media.add(numv(mb.getArrayItem(2)), numv(mb.getArrayItem(3)));
      }
      std::vector<R> boxes;
      for (auto& r : areas.rects) {
        R c{std::max(r.x0, media.x0), std::max(r.y0, media.y0), std::min(r.x1, media.x1), std::min(r.y1, media.y1)};
        if (!c.empty()) boxes.push_back(c);
      }
      int rot = ((int)numv(page.getKey("/Rotate"), 0) % 360 + 360) % 360;
      bool need_font = false;
      std::string marks = draw_boxes(boxes, *o, rot, need_font);
      if (need_font) {
        QH fonts = private_sub(res, "/Font");
        QH helv = QH::newDictionary();
        helv.replaceKey("/Type", QH::newName("/Font"));
        helv.replaceKey("/Subtype", QH::newName("/Type1"));
        helv.replaceKey("/BaseFont", QH::newName("/Helvetica-Bold"));
        helv.replaceKey("/Encoding", QH::newName("/WinAnsiEncoding"));
        fonts.replaceKey("/FlRdHelv", q.makeIndirectObject(helv));
      }
      page.replaceKey("/Contents", q.newStream("q\n" + body + "\nQ\n" + marks));
      // miniatura e dados privados de aplicativos mostram a página antiga
      page.removeKey("/Thumb");
      page.removeKey("/PieceInfo");
      try {
        ph.removeUnreferencedResources();
      } catch (...) {
      }
      // anotações e campos na área
      QH annots = page.getKey("/Annots");
      if (annots.isArray()) {
        std::set<QPDFObjGen> gone;
        for (int i = annots.getArrayNItems() - 1; i >= 0; --i) {
          QH a = annots.getArrayItem(i);
          QH rect = a.isDictionary() ? a.getKey("/Rect") : QH();
          if (!rect.isArray() || rect.getArrayNItems() != 4) continue;
          R ar;
          ar.add(numv(rect.getArrayItem(0)), numv(rect.getArrayItem(1)));
          ar.add(numv(rect.getArrayItem(2)), numv(rect.getArrayItem(3)));
          if (!areas.any_touch(ar)) continue;
          if (a.getKey("/Subtype").isNameAndEquals("/Widget") && a.isIndirect()) removed_widgets.insert(a.getObjGen());
          if (a.isIndirect()) gone.insert(a.getObjGen());
          QH pop = a.getKey("/Popup");
          if (pop.isIndirect()) gone.insert(pop.getObjGen());
        }
        for (int i = annots.getArrayNItems() - 1; i >= 0; --i) {
          QH a = annots.getArrayItem(i);
          if (a.isIndirect() && gone.count(a.getObjGen())) {
            annots.eraseItem(i);
            ++st.annots_removed;
          }
        }
      }
      ++st.pages;
    }

    // ---- limpeza do documento
    QH root = q.getRoot();
    QH trailer = q.getTrailer();
    std::set<QPDFObjGen> all_widgets;
    for (auto& page : pages) {
      QH annots = page.getKey("/Annots");
      if (!annots.isArray()) continue;
      for (int i = annots.getArrayNItems() - 1; i >= 0; --i) {
        QH a = annots.getArrayItem(i);
        if (!a.isDictionary()) continue;
        std::string sub = a.getKey("/Subtype").isName() ? a.getKey("/Subtype").getName() : "";
        bool drop = false;
        if (o->remove_annotations && sub != "/Link" && sub != "/Widget") drop = true;
        if (o->remove_forms && sub == "/Widget") drop = true;
        if (o->remove_attachments && sub == "/FileAttachment") drop = true;
        if (drop) {
          if (sub == "/Widget" && a.isIndirect()) removed_widgets.insert(a.getObjGen());
          annots.eraseItem(i);
          ++st.annots_removed;
          continue;
        }
        if (o->remove_javascript) {
          if (is_js_action(a.getKey("/A"))) a.removeKey("/A"), ++st.items_scrubbed;
          if (a.hasKey("/AA")) a.removeKey("/AA"), ++st.items_scrubbed;
        }
        if (!terms.empty()) {
          st.items_scrubbed += scrub_string_key(a, "/Contents", terms);
          st.items_scrubbed += scrub_string_key(a, "/T", terms);
        }
      }
      if (o->remove_javascript && page.hasKey("/AA")) page.removeKey("/AA");
      if (o->remove_structure) page.removeKey("/StructParents");
      if (o->remove_metadata) page.removeKey("/Metadata"), page.removeKey("/PieceInfo");
    }
    QH acro = root.getKey("/AcroForm");
    if (acro.isDictionary()) {
      if (o->remove_forms) {
        root.removeKey("/AcroForm");
      } else if (!removed_widgets.empty()) {
        int removed = 0;
        remove_from_fields(acro.getKey("/Fields"), removed_widgets, removed);
        st.fields_removed += removed;
      }
      if (o->remove_javascript && root.hasKey("/AcroForm")) {
        acro.removeKey("/CO");
        acro.removeKey("/XFA");
      }
    }
    if (o->remove_metadata) {
      if (trailer.hasKey("/Info")) trailer.removeKey("/Info"), ++st.items_scrubbed;
      if (root.hasKey("/Metadata")) root.removeKey("/Metadata"), ++st.items_scrubbed;
      root.removeKey("/PieceInfo");
    } else if (!terms.empty()) {
      QH info = trailer.getKey("/Info");
      if (info.isDictionary())
        for (auto& k : info.getKeys()) st.items_scrubbed += scrub_string_key(info, k.c_str(), terms);
      // XMP repete título/assunto: sai se contiver algum termo
      QH xmp = root.getKey("/Metadata");
      if (xmp.isStream()) {
        try {
          auto b = xmp.getStreamData(qpdf_dl_generalized);
          std::string x((const char*)b->getBuffer(), b->getSize());
          std::string copy = x;
          if (scrub_text(copy, terms)) root.removeKey("/Metadata"), ++st.items_scrubbed;
        } catch (...) {
        }
      }
    }
    QH names = root.getKey("/Names");
    if (names.isDictionary()) {
      if (o->remove_attachments && names.hasKey("/EmbeddedFiles")) names.removeKey("/EmbeddedFiles"), ++st.items_scrubbed;
      if (o->remove_javascript && names.hasKey("/JavaScript")) names.removeKey("/JavaScript"), ++st.items_scrubbed;
    }
    if (o->remove_attachments) root.removeKey("/AF");
    if (o->remove_javascript) {
      if (is_js_action(root.getKey("/OpenAction"))) root.removeKey("/OpenAction"), ++st.items_scrubbed;
      if (root.hasKey("/AA")) root.removeKey("/AA"), ++st.items_scrubbed;
    }
    if (o->remove_bookmarks && root.hasKey("/Outlines")) {
      root.removeKey("/Outlines");
      if (root.getKey("/PageMode").isNameAndEquals("/UseOutlines")) root.replaceKey("/PageMode", QH::newName("/UseNone"));
      ++st.items_scrubbed;
    } else if (!terms.empty() && root.getKey("/Outlines").isDictionary()) {
      st.items_scrubbed += scrub_outlines(root.getKey("/Outlines"), terms);
    }
    if (o->remove_structure && root.hasKey("/StructTreeRoot")) {
      root.removeKey("/StructTreeRoot");
      root.removeKey("/MarkInfo");
      ++st.items_scrubbed;
    }

    report(0.8f, 3, 0, 100);
    QPDFWriter w(q, tmp.c_str());
    w.setPreserveEncryption(false);  // versão final limpa, sem revisões antigas
    w.setObjectStreamMode(qpdf_o_generate);
    w.setCompressStreams(true);
    w.setDecodeLevel(qpdf_dl_generalized);
    w.registerProgressReporter(std::make_shared<Reporter>(progress, user));
    w.write();
  } catch (QPDFExc& x) {
    remove_path(tmp);
    if (x.getErrorCode() == qpdf_e_password)
      fl::set_error("senha");
    else
      fl::set_error("Não foi possível ler o PDF (" + x.getMessageDetail() + ")");
    return 0;
  } catch (std::exception& x) {
    remove_path(tmp);
    fl::set_error(std::string("Falha ao tarjar (") + x.what() + ")");
    return 0;
  }
  remove_path(out);
  if (!rename_path(tmp, out)) {
    std::vector<uint8_t> bytes;
    if (!fl::read_file(tmp, bytes) || !fl::write_file(out, bytes.data(), bytes.size())) {
      remove_path(tmp);
      fl::set_error("Não foi possível gravar o arquivo");
      return 0;
    }
    remove_path(tmp);
  }
  report(1.0f, 4, 0, 0);
  if (stats) *stats = st;
  return 1;
}
