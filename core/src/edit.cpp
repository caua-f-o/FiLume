// Editor de texto de PDF (qpdf + HarfBuzz). Versão 1: só texto horizontal
// desenhado direto no conteúdo da página.
//
// Princípio: edição cirúrgica. A página é analisada (glifos -> linhas ->
// parágrafos); ao editar um parágrafo, só os glifos dele saem do conteúdo
// (como na tarja, trocados por deslocamentos para o resto da linha não se
// mover) e o texto novo entra no mesmo ponto do conteúdo, dentro de
// "/FiLume <<...>> BDC ... EMC", com a CTM desfeita. Todo o resto da página
// continua como estava.
//
// Fontes: primeiro a própria fonte do PDF (se todos os caracteres puderem ser
// codificados com ela e o estilo não mudou), depois a fonte instalada de
// mesma família, depois um equivalente métrico (Carlito, Caladea, Liberation)
// e por fim uma genérica. Fontes novas entram como Type0/Identity-H com
// subconjunto (mantém os GIDs), /W e /ToUnicode.

#include <algorithm>
#include <atomic>
#include <array>
#include <sstream>
#include <functional>
#include <filesystem>
#include <chrono>
#include <random>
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
#include <qpdf/QPDFAcroFormDocumentHelper.hh>
#include <qpdf/QPDFAnnotationObjectHelper.hh>
#include <qpdf/QPDFFormFieldObjectHelper.hh>
#include <qpdf/QPDFObjectHandle.hh>
#include <qpdf/QPDFPageDocumentHelper.hh>
#include <qpdf/QPDFPageObjectHelper.hh>
#include <qpdf/QPDFWriter.hh>
#include <qpdf/QUtil.hh>

#include "agl.hpp"
#include "base14.hpp"
#include "codec.hpp"
#include "common.hpp"
#include "edit_internal.hpp"
#include "filume_core.h"

namespace fl::edit {
namespace {

// ------------------------------------------------------------------ geometria

R transform(const R& r, const M& m) {
  R o;
  double x, y;
  m.apply(r.x0, r.y0, x, y), o.add(x, y);
  m.apply(r.x1, r.y0, x, y), o.add(x, y);
  m.apply(r.x0, r.y1, x, y), o.add(x, y);
  m.apply(r.x1, r.y1, x, y), o.add(x, y);
  return o;
}

R inter(const R& a, const R& b) {
  R r;
  r.x0 = std::max(a.x0, b.x0);
  r.y0 = std::max(a.y0, b.y0);
  r.x1 = std::min(a.x1, b.x1);
  r.y1 = std::min(a.y1, b.y1);
  return r;
}

R big_rect() { return R{-1e9, -1e9, 1e9, 1e9}; }

char32_t cjk_unradical(char32_t c);
bool is_cjk(char32_t c);
std::u32string arabic_unform(const std::u32string& s);
bool is_rtl(char32_t c) {
  return (c >= 0x0590 && c <= 0x08FF) || (c >= 0xFB1D && c <= 0xFDFF) || (c >= 0xFE70 && c <= 0xFEFF) ||
         (c >= 0x10800 && c <= 0x10FFF) || c == 0x200F;
}
bool is_arabic(char32_t c) {
  return (c >= 0x0600 && c <= 0x08FF) || (c >= 0xFB50 && c <= 0xFDFF) || (c >= 0xFE70 && c <= 0xFEFF);
}
// letra/sinal forte da esquerda para a direita
bool is_ltr_strong(char32_t c) {
  if (is_rtl(c) || c < 0x41) return false;
  if (c < 0x80) return (c >= 0x41 && c <= 0x5A) || (c >= 0x61 && c <= 0x7A);
  return std::iswalpha((wint_t)c) || (c >= 0xC0 && c <= 0x24F) || is_cjk(c);
}

std::string hex_str(const std::string& bytes) { return hex_bytes(bytes); }

// ------------------------------------------------------------------ métricas das fontes do PDF

struct Range {
  int n;
  uint32_t lo, hi;
  uint32_t cid;
};

struct Metrics {
  bool composite = false, vertical = false;
  bool measurable = true;
  double sx = 0.001;
  double ascent = 0.8, descent = -0.2;
  double w[256] = {};
  bool known[256] = {};
  bool identity = true;
  std::vector<Range> codespace, cidranges;
  std::map<uint32_t, double> cw;
  double dw = 1000;

  struct Glyph {
    uint32_t code;
    int nbytes;
    double w;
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

int base14_index(std::string name) {
  auto plus = name.find('+');
  if (plus == 6) name = name.substr(7);
  std::string l = fl::lower(name);
  for (auto& c : l)
    if (c == ',' || c == ' ' || c == '_') c = '-';
  bool bold = l.find("bold") != std::string::npos || l.find("black") != std::string::npos;
  bool ital = l.find("italic") != std::string::npos || l.find("oblique") != std::string::npos;
  int style = (bold ? 1 : 0) + (ital ? 2 : 0);
  if (l.rfind("helvetica", 0) == 0 || l.rfind("arial", 0) == 0) return style;
  if (l.rfind("times", 0) == 0) return 4 + style;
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

void read_descriptor(QH fd, Metrics& f, double scale) {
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

uint32_t hexv(const std::string& h, int& n) {
  n = std::max(1, (int)(h.size() - 1 + 1) / 2);
  return (uint32_t)std::strtoul(h.c_str() + 1, nullptr, 16);
}

bool parse_cmap(const std::string& text, Metrics& f) {
  auto t = cmap_tokens(text);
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
        f.codespace.push_back({n1, lo, hi, 0});
      }
    } else if (t[i] == "begincidrange") {
      for (++i; i + 2 < t.size() && t[i] != "endcidrange"; i += 3) {
        int n1, n2;
        uint32_t lo = hexv(t[i], n1), hi = hexv(t[i + 1], n2);
        f.cidranges.push_back({n1, lo, hi, (uint32_t)std::strtoul(t[i + 2].c_str(), nullptr, 10)});
      }
    } else if (t[i] == "begincidchar") {
      for (++i; i + 1 < t.size() && t[i] != "endcidchar"; i += 2) {
        int n1;
        uint32_t c = hexv(t[i], n1);
        f.cidranges.push_back({n1, c, c, (uint32_t)std::strtoul(t[i + 1].c_str(), nullptr, 10)});
      }
    }
  }
  return !f.codespace.empty();
}

std::string stream_text(QH s) {
  try {
    auto b = s.getStreamData(qpdf_dl_generalized);
    return std::string((const char*)b->getBuffer(), b->getSize());
  } catch (...) {
    return {};
  }
}

// Codificação de fonte simples: nome do glifo de cada código.
void simple_names(QH fd, std::string names[256], bool symbolic, const std::string& subtype) {
  int enc_id = -1;
  QH enc = fd.getKey("/Encoding");
  QH base_enc = enc.isDictionary() ? enc.getKey("/BaseEncoding") : enc;
  if (base_enc.isName()) {
    const std::string& n = base_enc.getName();
    if (n == "/StandardEncoding") enc_id = 0;
    if (n == "/WinAnsiEncoding") enc_id = 1;
    if (n == "/MacRomanEncoding") enc_id = 2;
  }
  if (enc_id < 0 && !symbolic) enc_id = subtype == "/TrueType" ? 1 : 0;
  if (enc_id >= 0)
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
}

std::shared_ptr<Metrics> load_metrics(QH fd) {
  auto f = std::make_shared<Metrics>();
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
        f->measurable = false;
        f->codespace.push_back({2, 0, 0xFFFF, 0});
      }
    } else if (enc.isStream()) {
      f->identity = false;
      if (!parse_cmap(stream_text(enc), *f)) f->measurable = false;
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
      if (y1 > y0) f->ascent = y1, f->descent = y0;
    }
  }
  read_descriptor(fd.getKey("/FontDescriptor"), *f, scale);
  QH widths = fd.getKey("/Widths");
  if (widths.isArray()) {
    int first = (int)numv(fd.getKey("/FirstChar"), 0);
    QH fdesc = fd.getKey("/FontDescriptor");
    double missing = fdesc.isDictionary() ? numv(fdesc.getKey("/MissingWidth"), 0) : 0;
    for (int c = 0; c < 256; ++c) f->w[c] = missing, f->known[c] = true;
    for (int k = 0; k < widths.getArrayNItems(); ++k) {
      int c = first + k;
      if (c >= 0 && c < 256) f->w[c] = numv(widths.getArrayItem(k));
    }
    return f;
  }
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
  std::string names[256];
  simple_names(fd, names, false, "/Type1");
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

// ------------------------------------------------------------------ unicode

bool agl_lookup(const std::string& name0, std::u32string& out) {
  std::string name = name0.substr(0, name0.find('.'));
  if (name.empty()) return false;
  if (name.find('_') != std::string::npos) {
    std::u32string acc;
    size_t s = 0;
    while (s <= name.size()) {
      size_t e = name.find('_', s);
      if (e == std::string::npos) e = name.size();
      std::u32string part;
      if (!agl_lookup(name.substr(s, e - s), part)) return false;
      acc += part;
      s = e + 1;
    }
    out = acc;
    return !out.empty();
  }
  int lo = 0, hi = fl::agl::kCount - 1;
  while (lo <= hi) {
    int mid = (lo + hi) / 2;
    int c = std::strcmp(fl::agl::kList[mid].name, name.c_str());
    if (c == 0) {
      out = std::u32string(1, (char32_t)fl::agl::kList[mid].uv);
      return true;
    }
    if (c < 0)
      lo = mid + 1;
    else
      hi = mid - 1;
  }
  auto all_hex = [](const std::string& s) {
    for (char c : s)
      if (!isxdigit((unsigned char)c)) return false;
    return !s.empty();
  };
  if (name.size() >= 7 && name.compare(0, 3, "uni") == 0 && (name.size() - 3) % 4 == 0 && all_hex(name.substr(3))) {
    out.clear();
    for (size_t i = 3; i < name.size(); i += 4) out += (char32_t)std::strtoul(name.substr(i, 4).c_str(), nullptr, 16);
    return true;
  }
  if (name.size() >= 5 && name.size() <= 7 && name[0] == 'u' && all_hex(name.substr(1))) {
    out = std::u32string(1, (char32_t)std::strtoul(name.c_str() + 1, nullptr, 16));
    return true;
  }
  return false;
}

std::u32string utf16be_decode(const std::string& b) {
  std::u32string out;
  for (size_t i = 0; i + 1 < b.size(); i += 2) {
    uint32_t u = ((unsigned char)b[i] << 8) | (unsigned char)b[i + 1];
    if (u >= 0xD800 && u < 0xDC00 && i + 3 < b.size()) {
      uint32_t l = ((unsigned char)b[i + 2] << 8) | (unsigned char)b[i + 3];
      if (l >= 0xDC00 && l < 0xE000) {
        out += (char32_t)(0x10000 + ((u - 0xD800) << 10) + (l - 0xDC00));
        i += 2;
        continue;
      }
    }
    out += (char32_t)u;
  }
  return out;
}

std::string utf16be_encode(const std::u32string& t) {
  std::string out;
  auto put = [&](uint32_t u) { out += (char)(u >> 8), out += (char)(u & 0xFF); };
  for (char32_t c : t)
    if (c >= 0x10000) put(0xD800 + ((c - 0x10000) >> 10)), put(0xDC00 + ((c - 0x10000) & 0x3FF));
    else put((uint32_t)c);
  return out;
}

// /ActualText de um dicionário de marcação (texto real de glifos com ToUnicode errado)
std::u32string actual_text(QPDFObjectHandle d) {
  if (!d.isDictionary() || !d.getKey("/ActualText").isString()) return {};
  std::string b = d.getKey("/ActualText").getStringValue();
  if (b.size() >= 2 && (unsigned char)b[0] == 0xFE && (unsigned char)b[1] == 0xFF) return utf16be_decode(b.substr(2));
  std::u32string o;
  for (unsigned char c : b) o += (char32_t)c;
  return o;
}

std::string unhex(const std::string& tok) {  // "<0041" -> bytes
  std::string h = tok.substr(1), out;
  if (h.size() % 2) h += '0';
  for (size_t i = 0; i + 1 < h.size(); i += 2) out += (char)std::strtoul(h.substr(i, 2).c_str(), nullptr, 16);
  return out;
}

uint64_t ukey(uint32_t code, int nbytes) { return ((uint64_t)nbytes << 32) | code; }

void parse_tounicode(const std::string& text, std::map<uint64_t, std::u32string>& m) {
  auto t = cmap_tokens(text);
  for (size_t i = 0; i < t.size(); ++i) {
    if (t[i] == "beginbfchar") {
      for (++i; i + 1 < t.size() && t[i] != "endbfchar"; i += 2) {
        if (t[i][0] != '<' || t[i + 1][0] != '<') continue;
        int n;
        uint32_t c = hexv(t[i], n);
        m[ukey(c, n)] = utf16be_decode(unhex(t[i + 1]));
      }
    } else if (t[i] == "beginbfrange") {
      for (++i; i + 2 < t.size() && t[i] != "endbfrange";) {
        if (t[i][0] != '<' || t[i + 1][0] != '<') {
          ++i;
          continue;
        }
        int n, n2;
        uint32_t lo = hexv(t[i], n), hi = hexv(t[i + 1], n2);
        if (t[i + 2] == "[") {
          size_t j = i + 3;
          for (uint32_t c = lo; j < t.size() && t[j] != "]"; ++j, ++c)
            if (t[j][0] == '<') m[ukey(c, n)] = utf16be_decode(unhex(t[j]));
          i = j + 1;
        } else {
          std::string dst = unhex(t[i + 2]);
          for (uint32_t c = lo; c <= hi && c - lo < 65536; ++c) {
            std::string d = dst;
            if (!d.empty()) {
              uint32_t add = c - lo;
              size_t k = d.size();
              uint32_t last = ((unsigned char)d[k - 2 < k ? k - 2 : 0] << 8) | (unsigned char)d[k - 1];
              last += add;
              if (k >= 2) d[k - 2] = (char)((last >> 8) & 0xFF), d[k - 1] = (char)(last & 0xFF);
            }
            m[ukey(c, n)] = utf16be_decode(d);
          }
          i += 3;
        }
      }
    }
  }
}

// ------------------------------------------------------------------ fonte da página

struct PFont {
  std::string res;  // "/F1"
  std::string key;  // nome na interface quando difere de res (fontes de formulários: "/@2/F1")
  QH dict;
  bool indirect = false;
  QPDFObjGen og;
  std::shared_ptr<Metrics> m;
  std::map<uint64_t, std::u32string> uni;
  std::map<char32_t, std::string> reverse;  // fontes não embutidas: unicode -> código
  std::string basefont, family;
  bool bold = false, italic = false, serif = false;
  bool embedded = false, type3 = false;
};

std::string color_hex(uint32_t rgb) {
  char b[8];
  std::snprintf(b, sizeof b, "%06X", rgb & 0xFFFFFF);
  return b;
}

PFont load_pfont(const std::string& res, QH fd) {
  PFont p;
  p.res = res;
  p.dict = fd;
  if (fd.isIndirect()) p.indirect = true, p.og = fd.getObjGen();
  p.m = load_metrics(fd);
  if (!fd.isDictionary()) return p;
  std::string sub = fd.getKey("/Subtype").isName() ? fd.getKey("/Subtype").getName() : "";
  p.type3 = sub == "/Type3";
  p.basefont = fd.getKey("/BaseFont").isName() ? fd.getKey("/BaseFont").getName().substr(1) : "";
  QH desc = fd.getKey("/FontDescriptor");
  if (sub == "/Type0") {
    QH d = fd.getKey("/DescendantFonts");
    QH cid = d.isArray() && d.getArrayNItems() > 0 ? d.getArrayItem(0) : QH();
    if (cid.isDictionary()) desc = cid.getKey("/FontDescriptor");
  }
  int flags = 0;
  if (desc.isDictionary()) {
    flags = (int)numv(desc.getKey("/Flags"), 0);
    p.embedded = desc.hasKey("/FontFile") || desc.hasKey("/FontFile2") || desc.hasKey("/FontFile3");
  }
  if (p.type3) p.embedded = true;
  // Type3 (Chrome, Skia) não tem /BaseFont: o nome fica no descritor
  if (p.basefont.empty() && desc.isDictionary() && desc.getKey("/FontName").isName())
    p.basefont = desc.getKey("/FontName").getName().substr(1);
  std::string fam = p.basefont;
  if (fam.empty() && p.type3) fam = "Type3";
  family_of(fam, p.family, p.bold, p.italic);
  if (flags & 64) p.italic = true;
  if (flags & 262144) p.bold = true;
  if (desc.isDictionary() && numv(desc.getKey("/FontWeight"), 0) >= 600) p.bold = true;
  std::string lf = fl::lower(p.family);
  p.serif = (flags & 2) || (lf.find("serif") != std::string::npos && lf.find("sans") == std::string::npos) ||
            lf.find("times") != std::string::npos || lf.find("roman") != std::string::npos ||
            lf.find("cambria") != std::string::npos || lf.find("georgia") != std::string::npos ||
            lf.find("garamond") != std::string::npos;
  QH tu = fd.getKey("/ToUnicode");
  if (tu.isStream()) parse_tounicode(stream_text(tu), p.uni);
  if (sub != "/Type0") {
    bool symbolic = (flags & 4) && !(flags & 32);
    std::string names[256];
    simple_names(fd, names, symbolic, sub);
    for (int c = 0; c < 256; ++c) {
      if (names[c].empty()) continue;
      std::u32string u;
      if (!agl_lookup(names[c], u)) continue;
      p.uni.emplace(ukey((uint32_t)c, 1), u);  // ToUnicode tem prioridade
      if (!p.embedded && !symbolic && u.size() == 1 && p.m->measurable && p.m->known[c] &&
          (p.m->w[c] > 0 || u[0] == ' ') && !p.reverse.count(u[0]))
        p.reverse[u[0]] = std::string(1, (char)c);
    }
  }
  return p;
}

// ------------------------------------------------------------------ cor

uint32_t color_of(const std::string& op, bool* known) {
  std::vector<std::string> t;
  size_t i = 0;
  while (i < op.size()) {
    while (i < op.size() && isspace((unsigned char)op[i])) ++i;
    size_t j = i;
    while (j < op.size() && !isspace((unsigned char)op[j])) ++j;
    if (j > i) t.push_back(op.substr(i, j - i));
    i = j;
  }
  if (known) *known = false;
  if (t.empty()) return 0;
  std::string o = t.back();
  std::vector<double> v;
  for (size_t k = 0; k + 1 < t.size(); ++k) {
    char* end = nullptr;
    double d = std::strtod(t[k].c_str(), &end);
    if (end && *end == 0)
      v.push_back(d);
    else if (t[k] != "cs" && t[k][0] != '/')
      v.clear();
    if (t[k] == "cs") v.clear();
  }
  auto c255 = [](double x) { return (uint32_t)std::lround(std::clamp(x, 0.0, 1.0) * 255); };
  if (v.size() == 1 && (o == "g" || o == "sc" || o == "scn")) {
    if (known) *known = true;
    uint32_t g = c255(v[0]);
    return (g << 16) | (g << 8) | g;
  }
  if (v.size() == 3 && (o == "rg" || o == "sc" || o == "scn")) {
    if (known) *known = true;
    return (c255(v[0]) << 16) | (c255(v[1]) << 8) | c255(v[2]);
  }
  if (v.size() == 4 && (o == "k" || o == "sc" || o == "scn")) {
    if (known) *known = true;
    double k = v[3];
    return (c255((1 - v[0]) * (1 - k)) << 16) | (c255((1 - v[1]) * (1 - k)) << 8) | c255((1 - v[2]) * (1 - k));
  }
  return 0;
}

std::string rgb_op(uint32_t rgb) {
  double r = ((rgb >> 16) & 255) / 255.0, g = ((rgb >> 8) & 255) / 255.0, b = (rgb & 255) / 255.0;
  if (r == g && g == b) return num(r) + " g";
  return num(r) + " " + num(g) + " " + num(b) + " rg";
}

// ------------------------------------------------------------------ análise da página

struct GlyphRec {
  int op = 0, gi = 0;
  std::string bytes;
  std::u32string uni;
  double x = 0, y = 0;     // origem na linha de base (espaço da página)
  double adv = 0;          // largura natural (página)
  double size = 0, hs = 1; // tamanho vertical efetivo e escala horizontal
  double asc = 0, desc = 0;
  int font = -1, color = 0;
  int bt = -1;             // op do BT
  int mark = -1;           // op do BDC /FiLume que contém
  const char* reason = nullptr;  // nullptr = editável
  bool dup = false;              // repetição (negrito falso)
  int link = -1;                 // anotação de link (índice em Analysis::annots)
  int cell = -1;                 // célula de tabela que contém o glifo
  bool marker = false;           // marcador de item de lista (fora do texto editável)
  double ang = 0;                // ângulo da linha de base (rad, página)
};

struct Ctx {  // estado num ponto do conteúdo
  M ctm;
  R clip;
};

struct RectRec {
  int first_op, paint_op;
  R box;
  int color;
};

// Caminho pintado (ou de recorte), em coordenadas da página.
struct PathRec {
  int first_op = -1, paint_op = -1;
  R box;
  bool fill = false, stroke = false, clip = false, curves = false;
  double lw = 0;  // espessura do traço na página
  int fill_color = -1, stroke_color = -1;
  std::vector<R> rects;                      // subcaminhos retangulares (re ou polígono)
  std::vector<std::array<double, 4>> lines;  // segmentos retos (x0 y0 x1 y1)
  bool in_obj = false;                       // dentro de um bloco de objeto do FiLume
};

// Imagem ou XObject desenhado (Do / imagem embutida).
struct ImageRec {
  int op = -1;
  R box;
  bool form = false;
  bool in_obj = false;
};

// Anotação da página (links, campos de formulário, comentários).
struct AnnotRec {
  int idx = -1;  // posição em /Annots
  QH obj;
  std::string subtype;  // "Link", "Widget"…
  R rect;
  std::vector<R> quads;
  std::string target;  // links: "U:url", "P:página", "N:nome", "X"
  int block = -1;      // parágrafo ao qual o link pertence
};

struct Mark {
  int bdc = -1, emc = -1;
  QH dict;
  // parágrafo dentro de uma caixa de texto (objeto /tbox): largura e margem
  // interna da caixa, em pontos, no sistema local (origem no canto superior esquerdo)
  long long tbid = -1;
  double tbw = 0, tbpad = 0;
};

struct Line {
  std::vector<int> g;  // glifos (ordem visual)
  double y = 0, x0 = 1e18, x1 = -1e18, size = 0, asc = 0, desc = 0;
  const char* reason = nullptr;
  int mark = -1;
  int cell = -1;
  // item de lista: marcador no começo da linha
  int mkind = 0;          // 0 nenhum, 1 marcador (•), 2 número/letra
  std::u32string mtext;   // texto do marcador ("•", "3.", "b)")
  std::vector<int> mg;    // glifos do marcador (com o espaço/tab seguinte)
  int mpath = -1;         // marcador desenhado (índice em Analysis::paths)
  double mx = 0, tx = 0;  // x do marcador e do texto
  int frame = -1;         // quadro girado (Analysis::frames)
};

enum Align { AL_LEFT = 0, AL_CENTER = 1, AL_RIGHT = 2, AL_JUSTIFY = 3 };
const char* kAlignName[] = {"left", "center", "right", "justify"};

struct Block {
  std::vector<int> lines;
  R box;            // com ascendentes/descendentes
  double x0 = 0, x1 = 0;  // caixa de quebra de linha
  double size = 0, pitch = 0, indent = 0, hs = 1;
  double first_base = 0;
  int align = AL_LEFT;
  const char* reason = nullptr;
  int mark = -1;
  std::vector<bool> hard;   // por linha: termina em quebra forçada
  std::vector<int> rects;   // sublinhados (RectRec)
  std::set<int> underlined; // glifos sublinhados
  int anchor = -1;          // op onde o texto novo entra (BT ou BDC)
  int cell = -1;            // célula de tabela (índice em Analysis::cells)
  int mkind = 0;            // item de lista (ver Line)
  std::u32string mtext;
  double mx = 0, tx = 0;
  int frame = -1;           // texto girado: coordenadas no quadro Analysis::frames[frame]
  long long tbox = -1;      // caixa de texto (/Id do objeto) que contém o parágrafo
  double nat = 0;           // 1ª linha antes de um objeto (superior e inferior) a empurrar; 0 = nenhuma
};

// Tabela detectada pelas linhas de grade.
struct Table {
  R box;
  std::vector<double> xs, ys;  // linhas de grade (ys de cima para baixo)
  double pad = 2;              // margem interna das células
};

struct Cell {
  R box;
  int table = -1;
  int r0 = 0, r1 = 0, c0 = 0, c1 = 0;  // linhas/colunas da grade ocupadas
};

// Objeto com disposição do texto (o texto desvia dele).
struct WrapObs {
  long long id = -1;
  int mode = 0;  // 1 quadrado, 2 comprimido (contorno), 3 superior e inferior
  std::vector<std::pair<double, double>> poly;  // contorno na página
  R box;
  double dist = 9;
};

struct Analysis {
  bool wraps_ready = false;
  std::vector<WrapObs> wraps;  // objetos com disposição do texto (carregados sob demanda)
  std::vector<PFont> fonts;
  std::map<std::string, int> font_by_res;
  std::vector<std::string> colors;
  std::map<std::string, int> color_idx;
  std::vector<GlyphRec> glyphs;
  std::map<int, Ctx> ctx;  // por op de BT e de BDC /FiLume
  std::vector<RectRec> rects;
  std::vector<R> graphics;  // imagens e desenhos (aviso ao empurrar)
  std::vector<PathRec> paths;
  std::vector<ImageRec> images;
  std::vector<AnnotRec> annots;
  std::vector<Table> tables;
  std::vector<Cell> cells;
  std::set<int> rule_ops;  // ops de pintura que são linhas de tabela
  struct FormUse {
    int op;
    std::string name;
    QH x;
    M ctm;  // espaço do formulário -> página
  };
  std::vector<FormUse> form_uses;         // formulários (XObject) desenhados na página
  std::vector<int> fform;                 // por quadro: formulário (índice em form_uses) ou -1
  std::vector<M> frames;                  // página -> quadro girado (texto girado vira horizontal)
  std::vector<std::map<int, Ctx>> fctx;   // contexto dos BT em cada quadro
  std::map<int, Mark> marks;
  std::vector<Line> lines;
  std::vector<Block> blocks;
  R crop;
  int rotate = 0;
  bool forms = false;
  std::string error;
  int nops = 0;
};

// Deslocamento para baixo de uma faixa da página: pontos com y <= cut dentro de
// [x0, x1] descem shift(y) (escada: o espaço livre absorve parte do deslocamento).
struct Shift {
  double x0 = 0, x1 = 0, cut = 0;
  std::vector<std::pair<double, double>> steps;  // (y do topo do trecho, deslocamento), y decrescente
  double at(double y) const {
    if (y > cut) return 0;
    double s = 0;
    for (auto& st : steps)
      if (y <= st.first + 1e-6) s = st.second;
    return s;
  }
  bool active() const { return !steps.empty() && std::fabs(steps.front().second) > 1e-6; }
};

struct Plan {
  std::map<int, std::set<int>> remove;  // op -> glifos
  std::set<int> drop_ops;
  std::set<int> drop_marks;
  std::map<int, std::string> before;
  std::string append;
  Shift shift;
  std::set<int> shift_paths;              // op de pintura dos caminhos deslocados
  std::map<int, double> shift_images;     // op -> deslocamento (página)
};

struct GState {
  M ctm;
  int font = -1;
  double fs = 0, tc = 0, tw = 0, th = 1, tl = 0, ts = 0;
  int tr = 0;
  std::string fill = "0 g";
  std::string fill_cs;  // "/Cs1 cs " (prefixo para sc/scn)
  std::string stroke = "0 g";  // cor do traço já convertida para operador de preenchimento
  std::string stroke_cs;
  double lw = 1;
  R clip = big_rect();
};

struct Session;

class Walker : public QPDFObjectHandle::ParserCallbacks {
 public:
  Walker(Session& s, QH page, Analysis& a, const Plan* plan) : s_(s), a_(a), plan_(plan) {
    res_ = page.getKey("/Resources");
  }
  // começa com a matriz do quadro (análise de texto girado)
  void set_frame(const M& f) { gs_.ctm = f; }
  bool changed = false;
  std::string result() {
    flush_path(true);
    std::string r;
    size_t n = 0;
    for (auto& c : out_) n += c.size();
    r.reserve(n);
    for (auto& c : out_) r += c;
    return r;
  }
  void handleObject(QH obj) override {
    if (obj.isOperator())
      op(obj.getOperatorValue());
    else
      args_.push_back(obj);
  }
  void handleEOF() override {}

 private:
  Session& s_;
  Analysis& a_;
  const Plan* plan_;
  QH res_;
  GState gs_;
  std::vector<GState> stack_;
  M tm_, tlm_;
  std::vector<QH> args_;
  std::vector<std::string> out_;
  std::string path_;
  R path_box_;
  int path_first_ = -1, path_res_ = 0, path_segs_ = 0;
  bool clip_pending_ = false;
  struct POp {
    std::string op;
    std::vector<double> v;
  };
  std::vector<POp> pops_;  // caminho atual (espaço do usuário)
  struct MStack {
    int op;
    bool ours;
    size_t chunk;
    bool dirty;
    QH dict;
    bool actual_used = false;  // o /ActualText já foi dado ao primeiro glifo do trecho
    bool obj = false;          // bloco de objeto do FiLume (/FiLumeObj)
    bool tbox = false;         // caixa de texto (/FiLumeObj de /K /tbox)
    bool fltx = false;         // texto da caixa (/FlTx BMC)
  };
  std::vector<MStack> marked_;
  int in_obj_ = 0;  // dentro de quantos /FiLumeObj
  int in_tbox_ = 0, in_fltx_ = 0;
  QH tbox_;  // dicionário da caixa de texto atual
  std::vector<QH> bi_;
  int skip_ = 0;
  int bt_ = -1;

  bool rw() const { return plan_ != nullptr; }
  void emit(const std::string& s) {
    if (rw()) out_.push_back(s);
  }
  std::string args_text() {
    std::string s;
    for (auto& a : args_) s += a.unparse() + " ";
    return s;
  }
  void emit_op(const std::string& op) {
    if (rw()) out_.push_back(args_text() + op + "\n");
  }
  double arg(size_t i) { return i < args_.size() ? numv(args_[i]) : 0; }

  void flush_path(bool keep) {
    if (!path_.empty() && keep) emit(path_);
    path_.clear();
    pops_.clear();
    path_box_ = R{};
    clip_pending_ = false;
    path_first_ = -1;
    path_res_ = 0;
    path_segs_ = 0;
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
  int color_index(const std::string& c) {
    auto it = a_.color_idx.find(c);
    if (it != a_.color_idx.end()) return it->second;
    int i = (int)a_.colors.size();
    a_.colors.push_back(c);
    a_.color_idx[c] = i;
    return i;
  }
  int font_index(QH name);

  void op(const std::string& op) {
    int i = a_.nops++;
    if (skip_ > 0) {
      if (op == "BDC" || op == "BMC") ++skip_;
      if (op == "EMC") --skip_;
      args_.clear();
      return;
    }
    if (rw()) {
      auto b = plan_->before.find(i);
      if (b != plan_->before.end()) {
        if (!path_.empty()) flush_path(true);
        out_.push_back(b->second);
      }
    }
    if (!bi_.empty() || op == "BI") {
      inline_image(op);
      args_.clear();
      return;
    }
    static const std::set<std::string> path_ops = {"m", "l", "c", "v", "y", "h", "re"};
    static const std::set<std::string> paint_ops = {"S", "s", "f", "F", "f*", "B", "B*", "b", "b*", "n"};
    if (path_ops.count(op)) {
      if (path_.empty()) path_first_ = i;
      ++path_segs_;
      {
        POp po{op, {}};
        for (auto& a : args_) po.v.push_back(numv(a));
        pops_.push_back(std::move(po));
      }
      if (op == "re" && args_.size() >= 4) {
        ++path_res_;
        double x = arg(0), y = arg(1), w = arg(2), h = arg(3);
        path_point(x, y), path_point(x + w, y), path_point(x, y + h), path_point(x + w, y + h);
      } else {
        for (size_t k = 0; k + 1 < args_.size(); k += 2) path_point(arg(k), arg(k + 1));
      }
      path_ += args_text() + op + "\n";
      args_.clear();
      return;
    }
    if (op == "W" || op == "W*") {
      if (path_.empty()) path_first_ = i;
      pops_.push_back({op, {}});
      path_ += op + "\n";
      clip_pending_ = true;
      args_.clear();
      return;
    }
    if (paint_ops.count(op)) {
      bool clip = clip_pending_;
      if (clip && !path_box_.empty()) gs_.clip = inter(gs_.clip, path_box_);
      if (!rw() && in_tbox_ > 0 && in_fltx_ == 0) {
        flush_path(false);  // moldura da caixa de texto: não é tabela nem sublinhado
      } else if (!rw()) {
        if (!clip && (op == "f" || op == "F" || op == "f*") && path_res_ == 1 && path_segs_ == 1)
          a_.rects.push_back({path_first_ < 0 ? i : path_first_, i, path_box_, color_index(gs_.fill)});
        // traço horizontal simples (sublinhado do LibreOffice/Word)
        if (!clip && op == "S" && path_res_ == 0 && path_segs_ == 2 && !path_box_.empty() &&
            path_box_.y1 - path_box_.y0 < 0.01 * std::max(1.0, path_box_.x1 - path_box_.x0)) {
          double sc = std::sqrt(std::fabs(gs_.ctm.a * gs_.ctm.d - gs_.ctm.b * gs_.ctm.c));
          double half = std::max(0.05, gs_.lw * sc / 2);
          R box = path_box_;
          box.y0 -= half, box.y1 += half;
          a_.rects.push_back({path_first_ < 0 ? i : path_first_, i, box, color_index(gs_.stroke)});
        }
        if (op != "n" && !path_box_.empty()) a_.graphics.push_back(path_box_);
        record_path(op, i, clip);
        flush_path(false);
      } else if (plan_->drop_ops.count(i)) {
        changed = true;
        flush_path(false);
      } else if (plan_->shift_paths.count(i)) {
        changed = true;
        std::string p = shifted_path();
        path_.clear();
        emit(p + op + "\n");
        flush_path(false);
      } else {
        path_ += op + "\n";
        flush_path(true);
      }
      args_.clear();
      return;
    }
    if (!path_.empty()) flush_path(true);

    if (op == "q") {
      stack_.push_back(gs_);
    } else if (op == "Q") {
      if (!stack_.empty()) gs_ = stack_.back(), stack_.pop_back();
    } else if (op == "cm" && args_.size() == 6) {
      M m{arg(0), arg(1), arg(2), arg(3), arg(4), arg(5)};
      gs_.ctm = m * gs_.ctm;
    } else if (op == "BT") {
      tm_ = tlm_ = M{};
      bt_ = i;
      if (!rw()) a_.ctx[i] = Ctx{gs_.ctm, gs_.clip};
    } else if (op == "ET") {
      bt_ = -1;
    } else if (op == "Tf" && args_.size() == 2) {
      gs_.fs = arg(1);
      gs_.font = font_index(args_[0]);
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
    } else if (op == "Tr") {
      gs_.tr = (int)arg(0);
    } else if (op == "Td" || op == "TD") {
      if (op == "TD") gs_.tl = -arg(1);
      tlm_ = M{1, 0, 0, 1, arg(0), arg(1)} * tlm_;
      tm_ = tlm_;
    } else if (op == "Tm" && args_.size() == 6) {
      tlm_ = tm_ = M{arg(0), arg(1), arg(2), arg(3), arg(4), arg(5)};
    } else if (op == "T*") {
      next_line();
    } else if (op == "rg" || op == "g" || op == "k") {
      gs_.fill = args_text() + op;
      gs_.fill_cs.clear();
    } else if (op == "cs" && args_.size() == 1) {
      gs_.fill_cs = args_text() + "cs ";
      gs_.fill = gs_.fill_cs + (args_[0].isName() && args_[0].getName() == "/Pattern" ? "" : "");
      // valor inicial da nova cor: preto no espaço (aproximação)
      gs_.fill = gs_.fill_cs + "0 sc";
      if (args_[0].isName()) {
        std::string n = args_[0].getName();
        if (n == "/DeviceRGB") gs_.fill = gs_.fill_cs + "0 0 0 sc";
        if (n == "/DeviceCMYK") gs_.fill = gs_.fill_cs + "0 0 0 1 sc";
      }
    } else if (op == "sc" || op == "scn") {
      gs_.fill = gs_.fill_cs + args_text() + op;
    } else if (op == "RG" || op == "G" || op == "K") {
      gs_.stroke = args_text() + (op == "RG" ? "rg" : op == "G" ? "g" : "k");
      gs_.stroke_cs.clear();
    } else if (op == "CS" && args_.size() == 1) {
      gs_.stroke_cs = args_text() + "cs ";
      gs_.stroke = gs_.stroke_cs + "0 sc";
    } else if (op == "SC" || op == "SCN") {
      gs_.stroke = gs_.stroke_cs + args_text() + (op == "SC" ? "sc" : "scn");
    } else if (op == "w") {
      gs_.lw = arg(0);
    } else if (op == "Tj" || op == "TJ" || op == "'" || op == "\"") {
      show(op, i);
      args_.clear();
      return;
    } else if (op == "Do" && args_.size() == 1 && args_[0].isName()) {
      if (!rw()) {
        QH x = lookup("/XObject", args_[0].getName());
        if (x.isStream()) {
          QH d = x.getDict();
          std::string sub = d.getKey("/Subtype").isName() ? d.getKey("/Subtype").getName() : "";
          if (sub == "/Form") a_.forms = true;
          R box = transform(R{0, 0, 1, 1}, gs_.ctm);
          if (sub == "/Form") {
            QH bb = d.getKey("/BBox");
            M fm;
            QH mx = d.getKey("/Matrix");
            if (mx.isArray() && mx.getArrayNItems() == 6)
              fm = M{numv(mx.getArrayItem(0)), numv(mx.getArrayItem(1)), numv(mx.getArrayItem(2)), numv(mx.getArrayItem(3)),
                     numv(mx.getArrayItem(4)), numv(mx.getArrayItem(5))};
            a_.form_uses.push_back({i, args_[0].getName(), x, fm * gs_.ctm});
            if (bb.isArray() && bb.getArrayNItems() == 4)
              box = transform(R{numv(bb.getArrayItem(0)), numv(bb.getArrayItem(1)), numv(bb.getArrayItem(2)),
                                numv(bb.getArrayItem(3))},
                              fm * gs_.ctm);
          }
          a_.graphics.push_back(box);
          a_.images.push_back({i, box, sub == "/Form", in_obj_ > 0});
        }
      } else {
        auto it = plan_->shift_images.find(i);
        if (it != plan_->shift_images.end() && std::isnan(it->second)) {  // removida (página nova do fluxo)
          changed = true;
          args_.clear();
          return;
        }
        if (it != plan_->shift_images.end()) {
          changed = true;
          emit("q\n" + shift_cm(it->second) + args_text() + op + "\nQ\n");
          args_.clear();
          return;
        }
      }
    } else if (op == "BDC" || op == "BMC") {
      MStack mk{i, false, out_.size(), false, QH()};
      if (op == "BDC" && args_.size() == 2) {
        QH d = args_[1];
        if (d.isName()) d = lookup("/Properties", d.getName());
        mk.dict = d;
        mk.ours = args_[0].isName() && args_[0].getName() == "/FiLume";
        mk.obj = args_[0].isName() && args_[0].getName() == "/FiLumeObj";
        if (mk.obj && d.isDictionary() && d.getKey("/K").isName() && d.getKey("/K").getName() == "/tbox") {
          // caixa de texto: o texto de dentro continua editável
          mk.obj = false;
          mk.tbox = true;
          ++in_tbox_;
          tbox_ = d;
        }
        if (mk.obj) ++in_obj_;
      }
      if (op == "BMC" && args_.size() == 1 && args_[0].isName() && args_[0].getName() == "/FlTx" && in_tbox_ > 0) {
        mk.fltx = true;
        ++in_fltx_;
      }
      if (mk.ours) {
        if (rw() && plan_->drop_marks.count(i)) {
          skip_ = 1;
          changed = true;
          args_.clear();
          return;
        }
        if (!rw()) {
          a_.ctx[i] = Ctx{gs_.ctm, gs_.clip};
          a_.marks[i] = Mark{i, -1, mk.dict};
          if (in_fltx_ > 0 && tbox_.isDictionary()) {
            auto& m = a_.marks[i];
            QH L = tbox_.getKey("/L");
            if (L.isArray() && L.getArrayNItems() == 6) m.tbw = std::hypot(numv(L.getArrayItem(0)), numv(L.getArrayItem(1)));
            m.tbpad = numv(tbox_.getKey("/Pd"), 7.2);
            m.tbid = (long long)numv(tbox_.getKey("/Id"), -1);
          }
        }
      }
      marked_.push_back(mk);
    } else if (op == "EMC") {
      if (!marked_.empty()) {
        MStack mk = marked_.back();
        marked_.pop_back();
        if (mk.obj) --in_obj_;
        if (mk.tbox) --in_tbox_;
        if (mk.fltx) --in_fltx_;
        if (mk.ours && !rw()) a_.marks[mk.op].emc = i;
        if (rw() && mk.dirty && !mk.ours && mk.dict.isDictionary() && mk.chunk < out_.size()) {
          QH nd = mk.dict.shallowCopy();
          bool had = false;
          for (const char* k : {"/ActualText", "/Alt", "/E"})
            if (nd.hasKey(k)) nd.removeKey(k), had = true;
          if (had) {
            std::string chunk = out_[mk.chunk];
            auto sp = chunk.find(' ');
            out_[mk.chunk] = chunk.substr(0, sp) + " " + nd.unparse() + " BDC\n";
          }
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

  int current_mark() const {
    for (auto it = marked_.rbegin(); it != marked_.rend(); ++it)
      if (it->ours) return it->op;
    return -1;
  }

  void show(const std::string& op, int opi);

  // Translação (no espaço do usuário atual) que desce `dy` pontos na página.
  std::string shift_cm(double dy) {
    M inv;
    if (!gs_.ctm.invert(inv)) return "";
    double ux = inv.c * -dy, uy = inv.d * -dy;
    return "1 0 0 1 " + num(ux) + " " + num(uy) + " cm\n";
  }

  // Ponto do usuário -> página -> deslocado -> usuário.
  void shift_point(double& x, double& y) {
    double px, py;
    gs_.ctm.apply(x, y, px, py);
    double d = plan_->shift.at(py);
    if (std::fabs(d) < 1e-9) return;
    M inv;
    if (!gs_.ctm.invert(inv)) return;
    inv.apply(px, py - d, x, y);
  }

  // Caminho atual reescrito com os pontos deslocados.
  std::string shifted_path() {
    std::string o;
    bool axis = std::fabs(gs_.ctm.b) < 1e-9 && std::fabs(gs_.ctm.c) < 1e-9;
    for (auto& po : pops_) {
      if (po.op == "re" && po.v.size() >= 4) {
        double x0 = po.v[0], y0 = po.v[1], x1 = po.v[0] + po.v[2], y1 = po.v[1] + po.v[3];
        if (axis) {
          shift_point(x0, y0);
          shift_point(x1, y1);
          // os dois cantos de baixo/cima podem descer de forma diferente
          double ax = po.v[0], ay = po.v[1] + po.v[3], bx = po.v[0] + po.v[2], by = po.v[1];
          shift_point(ax, ay);
          shift_point(bx, by);
          double nx0 = x0, ny0 = std::min(y0, by), nx1 = x1, ny1 = std::max(y1, ay);
          if (po.v[3] < 0) ny0 = std::max(y0, by), ny1 = std::min(y1, ay);
          o += num(nx0) + " " + num(ny0) + " " + num(nx1 - nx0) + " " + num(ny1 - ny0) + " re\n";
        } else {
          double px[4] = {po.v[0], po.v[0] + po.v[2], po.v[0] + po.v[2], po.v[0]};
          double py[4] = {po.v[1], po.v[1], po.v[1] + po.v[3], po.v[1] + po.v[3]};
          for (int k = 0; k < 4; ++k) {
            shift_point(px[k], py[k]);
            o += num(px[k]) + " " + num(py[k]) + (k == 0 ? " m\n" : " l\n");
          }
          o += "h\n";
        }
        continue;
      }
      std::string line;
      for (size_t k = 0; k + 1 < po.v.size(); k += 2) {
        double x = po.v[k], y = po.v[k + 1];
        shift_point(x, y);
        line += num(x) + " " + num(y) + " ";
      }
      o += line + po.op + "\n";
    }
    return o;
  }

  // Registro do caminho pintado (análise).
  void record_path(const std::string& op, int i, bool clip) {
    PathRec p;
    p.first_op = path_first_ < 0 ? i : path_first_;
    p.paint_op = i;
    p.box = path_box_;
    p.clip = clip;
    p.fill = op == "f" || op == "F" || op == "f*" || op == "B" || op == "B*" || op == "b" || op == "b*";
    p.stroke = op == "S" || op == "s" || op == "B" || op == "B*" || op == "b" || op == "b*";
    if (p.fill) p.fill_color = color_index(gs_.fill);
    if (p.stroke) p.stroke_color = color_index(gs_.stroke);
    double sc = std::sqrt(std::fabs(gs_.ctm.a * gs_.ctm.d - gs_.ctm.b * gs_.ctm.c));
    p.lw = gs_.lw * sc;
    if (p.lw <= 0) p.lw = 0.5;  // traço "mais fino possível"
    auto pg = [&](double x, double y) {
      double px, py;
      gs_.ctm.apply(x, y, px, py);
      return std::pair<double, double>(px, py);
    };
    std::pair<double, double> cur{0, 0}, start{0, 0};
    std::vector<std::pair<double, double>> poly;
    bool poly_ok = true;
    auto close_poly = [&]() {
      // polígono de 4 cantos alinhado aos eixos = retângulo
      if (poly.size() >= 4 && poly.size() <= 5 && poly_ok) {
        R r;
        for (auto& q : poly) r.add(q.first, q.second);
        bool axis = true;
        for (auto& q : poly)
          if (!((std::fabs(q.first - r.x0) < 0.05 || std::fabs(q.first - r.x1) < 0.05) &&
                (std::fabs(q.second - r.y0) < 0.05 || std::fabs(q.second - r.y1) < 0.05)))
            axis = false;
        if (axis) p.rects.push_back(r);
      }
      poly.clear();
      poly_ok = true;
    };
    for (auto& po : pops_) {
      if (po.op == "re" && po.v.size() >= 4) {
        close_poly();
        R r;
        auto a = pg(po.v[0], po.v[1]), b = pg(po.v[0] + po.v[2], po.v[1] + po.v[3]);
        auto c = pg(po.v[0] + po.v[2], po.v[1]), d = pg(po.v[0], po.v[1] + po.v[3]);
        r.add(a.first, a.second), r.add(b.first, b.second), r.add(c.first, c.second), r.add(d.first, d.second);
        p.rects.push_back(r);
        cur = start = a;
      } else if (po.op == "m" && po.v.size() >= 2) {
        close_poly();
        cur = start = pg(po.v[0], po.v[1]);
        poly.push_back(cur);
      } else if (po.op == "l" && po.v.size() >= 2) {
        auto n = pg(po.v[0], po.v[1]);
        p.lines.push_back({cur.first, cur.second, n.first, n.second});
        cur = n;
        poly.push_back(cur);
      } else if (po.op == "h") {
        if (std::fabs(cur.first - start.first) > 1e-6 || std::fabs(cur.second - start.second) > 1e-6)
          p.lines.push_back({cur.first, cur.second, start.first, start.second});
        cur = start;
        close_poly();
      } else if (po.op == "c" || po.op == "v" || po.op == "y") {
        p.curves = true;
        poly_ok = false;
        if (po.v.size() >= 2) cur = pg(po.v[po.v.size() - 2], po.v[po.v.size() - 1]);
      }
    }
    if (p.fill) close_poly();
    p.in_obj = in_obj_ > 0;
    if (!p.box.empty()) a_.paths.push_back(std::move(p));
  }

  void inline_image(const std::string& op) {
    if (op == "BI") {
      bi_.clear();
      bi_.push_back(QH::newNull());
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
      if (!rw()) {
        R box = transform(R{0, 0, 1, 1}, gs_.ctm);
        a_.graphics.push_back(box);
        a_.images.push_back({a_.nops - 1, box, false, in_obj_ > 0});
        return;
      }
      std::string orig = "BI\n";
      for (auto& x : kv) orig += x.unparse() + " ";
      orig += "ID " + data + "EI\n";
      auto it = plan_->shift_images.find(a_.nops - 1);
      if (it != plan_->shift_images.end() && std::isnan(it->second)) {
        changed = true;
        return;
      }
      if (it != plan_->shift_images.end()) {
        changed = true;
        orig = "q\n" + shift_cm(it->second) + orig + "Q\n";
      }
      emit(orig);
    }
  }
};

// ------------------------------------------------------------------ fontes novas (embutidas)

struct NewFont {
  const FaceInfo* face = nullptr;
  std::shared_ptr<Shaper> sh;
  std::map<int, std::string> res;  // nome do recurso em cada página ("/FlEd1")
  std::string ps;    // nome PostScript com prefixo de subconjunto
  QH type0, cid, desc, file, tounicode;
  std::map<uint32_t, std::u32string> uni;
  std::set<uint32_t> gids;
  bool dirty = true;
  double asc = 800, desc_m = -200, ul_pos = -100, ul_th = 50;
};

// Estado de uma página antes de uma edição (desfazer/refazer): conteúdo,
// lista de anotações e os dicionários alterados (links movidos, campos…).
struct Snap {
  int page = -1;
  int group = 0;  // várias páginas desfeitas de uma vez (fluxo entre páginas)
  int kind = 0;   // 0 conteúdo; 1 página criada (desfazer remove); 2 página removida (desfazer recoloca)
  QH pageobj;
  QH contents;
  bool has_annots = false;
  QH annots;
  std::vector<std::pair<QH, QH>> dicts;  // objeto, cópia rasa do dicionário
};

Snap capture(QH pg, int page, const std::vector<QH>& objs) {
  Snap sn;
  sn.page = page;
  sn.contents = pg.getKey("/Contents");
  sn.has_annots = pg.hasKey("/Annots");
  sn.annots = pg.getKey("/Annots");
  std::set<QPDFObjGen> seen;
  for (QH o : objs) {
    if (!o.isDictionary()) continue;
    if (o.isIndirect() && !seen.insert(o.getObjGen()).second) continue;
    sn.dicts.push_back({o, o.shallowCopy()});
  }
  return sn;
}

void restore(QH pg, const Snap& sn) {
  pg.replaceKey("/Contents", sn.contents);
  if (sn.has_annots)
    pg.replaceKey("/Annots", sn.annots);
  else if (pg.hasKey("/Annots"))
    pg.removeKey("/Annots");
  for (auto pr : sn.dicts) {
    QH obj = pr.first, copy = pr.second;
    for (auto& k : obj.getKeys())
      if (!copy.hasKey(k)) obj.removeKey(k);
    for (auto& k : copy.getKeys()) obj.replaceKey(k, copy.getKey(k));
  }
}

struct Session {
  QPDF q;
  std::vector<QH> pages;
  std::map<int, std::shared_ptr<Analysis>> cache;
  std::map<QPDFObjGen, std::map<std::u32string, std::string>> observed;
  std::vector<std::unique_ptr<NewFont>> nfonts;
  std::map<const FaceInfo*, NewFont*> by_face;
  std::vector<Snap> undo, redo;
  std::map<int, std::string> pending_dirty;  // áreas mudadas por relayouts internos (linhas "D")
  std::string flow_events;  // fluxo: "P\tpág" (mudou), "N\tpág" (criada), "X\tpág" (removida), "W\taviso"
  bool flow = false;        // passar texto para a página seguinte
  int flow_doc = -1;        // o documento tem estrutura de documento (-1: ainda não visto)
  int next_group = 1;
  bool signed_doc = false;
  int counter = 0;
};

int Walker::font_index(QH name) {
  if (!name.isName()) return -1;
  std::string n = name.getName();
  auto it = a_.font_by_res.find(n);
  if (it != a_.font_by_res.end()) return it->second;
  QH fd = lookup("/Font", n);
  int idx = (int)a_.fonts.size();
  a_.fonts.push_back(load_pfont(n, fd));
  a_.font_by_res[n] = idx;
  return idx;
}

void Walker::show(const std::string& op, int opi) {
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
  static Metrics fallback = [] {
    Metrics m;
    m.measurable = false;
    return m;
  }();
  PFont* pf = gs_.font >= 0 ? &a_.fonts[(size_t)gs_.font] : nullptr;
  const Metrics& f = pf && pf->m ? *pf->m : fallback;
  double fs = gs_.fs, th = gs_.th;
  const std::set<int>* rm = nullptr;
  if (rw()) {
    auto it = plan_->remove.find(opi);
    if (it != plan_->remove.end()) rm = &it->second;
  }
  struct G {
    std::string bytes;
    double adv;
    bool take;
  };
  struct Item {
    bool is_num;
    double n;
    std::vector<G> glyphs;
  };
  std::vector<Item> list;
  M tm = tm_;
  int gi = 0;
  int mark = current_mark();
  int color = rw() ? 0 : color_index(gs_.fill);
  std::vector<Metrics::Glyph> gl;
  bool any = false;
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
      std::string bytes = s.substr(pos, (size_t)g.nbytes);
      bool take = rm && rm->count(gi);
      if (!rw()) {
        M trm = M{fs * th, 0, 0, fs, 0, gs_.ts} * tm * gs_.ctm;
        GlyphRec r;
        r.op = opi;
        r.gi = gi;
        r.bytes = bytes;
        if (pf) {
          auto u = pf->uni.find(ukey(g.code, g.nbytes));
          if (u != pf->uni.end()) r.uni = u->second;
          if (!marked_.empty() && !marked_.back().actual_used) {
            std::u32string at = actual_text(marked_.back().dict);
            if (!at.empty()) r.uni = at, marked_.back().actual_used = true;
          }
          for (auto& ch : r.uni) ch = cjk_unradical(ch);
          r.uni = arabic_unform(r.uni);
        }
        r.x = trm.e;
        r.y = trm.f;
        r.ang = std::atan2(trm.b, trm.a);
        r.size = trm.d;
        r.hs = std::fabs(trm.d) > 1e-9 ? trm.a / trm.d : 1;
        r.adv = w0 * trm.a;
        r.asc = f.ascent * trm.d;
        r.desc = f.descent * trm.d;
        r.font = gs_.font;
        r.color = color;
        r.bt = bt_;
        r.mark = mark;
        bool upright = trm.a > 1e-6 && trm.d > 1e-6 && std::fabs(trm.b) < 1e-3 * trm.a && std::fabs(trm.c) < 1e-3 * trm.d;
        if (!pf || !f.measurable || !g.known)
          r.reason = "fonte";
        else if (f.vertical)
          r.reason = "vertical";
        else if (!upright)
          r.reason = "girado";
        else if (gs_.tr == 3 || gs_.tr == 7)
          r.reason = "invisivel";
        else if (gs_.tr != 0)
          r.reason = "contorno";
        else if (r.uni.empty())
          r.reason = "sem-unicode";
        else if (r.size < 1 || r.size > 400)
          r.reason = "tamanho";
        // texto de um desenho/grupo já editado como objeto: muda junto com o objeto
        if (in_obj_ > 0) r.reason = "objeto";
        a_.glyphs.push_back(std::move(r));
        if (pf && pf->indirect && !a_.glyphs.back().uni.empty() && a_.glyphs.back().uni.size() <= 3 &&
            !a_.glyphs.back().reason)
          s_.observed[pf->og].emplace(a_.glyphs.back().uni, bytes);
      }
      any = any || take;
      item.glyphs.push_back({bytes, adv, take});
      pos += (size_t)g.nbytes;
      tm = M{1, 0, 0, 1, adv, 0} * tm;
      ++gi;
    }
    list.push_back(std::move(item));
  }
  tm_ = tm;
  if (!rw()) return;
  if (!any) {
    emit(original);
    return;
  }
  changed = true;
  for (auto& m : marked_) m.dirty = true;
  std::string arr = "[";
  std::string run;
  double pending = 0;
  bool has_pending = false;
  auto flush_run = [&]() {
    if (!run.empty()) arr += hex_str(run) + " ";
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
        flush_run();
        pending += -g.adv * k;
        has_pending = true;
      } else {
        flush_num();
        run += g.bytes;
      }
    }
    flush_run();
  }
  flush_run();
  flush_num();
  arr += "] TJ\n";
  emit(prefix + arr);
}

// ------------------------------------------------------------------ linhas e parágrafos

// Radicais Kangxi / suplemento de radicais CJK -> ideograma comum (o Chrome
// mapeia alguns ideogramas para os radicais no ToUnicode: 长 vira ⻓).
char32_t cjk_unradical(char32_t c) {
  if (c < 0x2E80 || c > 0x2FDF) return c;
  static const std::pair<uint16_t,uint16_t> kRadicals[] = {{0x2E8C,0x5C0F},{0x2E8D,0x5C0F},{0x2E95,0x5F50},{0x2EA7,0x725B},{0x2EAA,0x758B},{0x2EAE,0x7AF9},{0x2EB3,0x7F51},{0x2EB7,0x7F8A},{0x2EB9,0x8001},{0x2EBB,0x957F},{0x2EBC,0x8089},{0x2EBE,0x8279},{0x2EC4,0x897F},{0x2EC5,0x89C1},{0x2EC6,0x89D2},{0x2EC8,0x8BA0},{0x2EC9,0x8D1D},{0x2ECB,0x8F66},{0x2ECF,0x9091},{0x2ED2,0x957F},{0x2ED3,0x957F},{0x2ED4,0x95E8},{0x2ED6,0x961D},{0x2ED8,0x9752},{0x2EDA,0x9875},{0x2EDB,0x98CE},{0x2EDC,0x98DE},{0x2EDD,0x98DF},{0x2EDF,0x98E0},{0x2EE0,0x9963},{0x2EE2,0x9A6C},{0x2EE3,0x9AA8},{0x2EE4,0x9B3C},{0x2EE5,0x9C7C},{0x2EE6,0x9E1F},{0x2EE7,0x5364},{0x2EE8,0x9EA6},{0x2EE9,0x9EC4},{0x2EEA,0x9EFE},{0x2EEB,0x6589},{0x2EEC,0x9F50},{0x2EED,0x6B6F},{0x2EEE,0x9F7F},{0x2EEF,0x7ADC},{0x2EF0,0x9F99},{0x2EF1,0x9F9C},{0x2EF2,0x4E80},{0x2EF3,0x9F9F},{0x2F00,0x4E00},{0x2F01,0x4E28},{0x2F02,0x4E36},{0x2F03,0x4E3F},{0x2F04,0x4E59},{0x2F05,0x4E85},{0x2F06,0x4E8C},{0x2F07,0x4EA0},{0x2F08,0x4EBA},{0x2F09,0x513F},{0x2F0A,0x5165},{0x2F0B,0x516B},{0x2F0C,0x5182},{0x2F0D,0x5196},{0x2F0E,0x51AB},{0x2F0F,0x51E0},{0x2F10,0x51F5},{0x2F11,0x5200},{0x2F12,0x529B},{0x2F13,0x52F9},{0x2F14,0x5315},{0x2F15,0x531A},{0x2F16,0x5338},{0x2F17,0x5341},{0x2F18,0x535C},{0x2F19,0x5369},{0x2F1A,0x5382},{0x2F1B,0x53B6},{0x2F1C,0x53C8},{0x2F1D,0x53E3},{0x2F1E,0x56D7},{0x2F1F,0x571F},{0x2F20,0x58EB},{0x2F21,0x5902},{0x2F22,0x590A},{0x2F23,0x5915},{0x2F24,0x5927},{0x2F25,0x5973},{0x2F26,0x5B50},{0x2F27,0x5B80},{0x2F28,0x5BF8},{0x2F29,0x5C0F},{0x2F2A,0x5C22},{0x2F2B,0x5C38},{0x2F2C,0x5C6E},{0x2F2D,0x5C71},{0x2F2E,0x5DDB},{0x2F2F,0x5DE5},{0x2F30,0x5DF1},{0x2F31,0x5DFE},{0x2F32,0x5E72},{0x2F33,0x5E7A},{0x2F34,0x5E7F},{0x2F35,0x5EF4},{0x2F36,0x5EFE},{0x2F37,0x5F0B},{0x2F38,0x5F13},{0x2F39,0x5F50},{0x2F3A,0x5F61},{0x2F3B,0x5F73},{0x2F3C,0x5FC3},{0x2F3D,0x6208},{0x2F3E,0x6236},{0x2F3F,0x624B},{0x2F40,0x652F},{0x2F41,0x6534},{0x2F42,0x6587},{0x2F43,0x6597},{0x2F44,0x65A4},{0x2F45,0x65B9},{0x2F46,0x65E0},{0x2F47,0x65E5},{0x2F48,0x66F0},{0x2F49,0x6708},{0x2F4A,0x6728},{0x2F4B,0x6B20},{0x2F4C,0x6B62},{0x2F4D,0x6B79},{0x2F4E,0x6BB3},{0x2F4F,0x6BCB},{0x2F50,0x6BD4},{0x2F51,0x6BDB},{0x2F52,0x6C0F},{0x2F53,0x6C14},{0x2F54,0x6C34},{0x2F55,0x706B},{0x2F56,0x722A},{0x2F57,0x7236},{0x2F58,0x723B},{0x2F59,0x723F},{0x2F5A,0x7247},{0x2F5B,0x7259},{0x2F5C,0x725B},{0x2F5D,0x72AC},{0x2F5E,0x7384},{0x2F5F,0x7389},{0x2F60,0x74DC},{0x2F61,0x74E6},{0x2F62,0x7518},{0x2F63,0x751F},{0x2F64,0x7528},{0x2F65,0x7530},{0x2F66,0x758B},{0x2F67,0x7592},{0x2F68,0x7676},{0x2F69,0x767D},{0x2F6A,0x76AE},{0x2F6B,0x76BF},{0x2F6C,0x76EE},{0x2F6D,0x77DB},{0x2F6E,0x77E2},{0x2F6F,0x77F3},{0x2F70,0x793A},{0x2F71,0x79B8},{0x2F72,0x79BE},{0x2F73,0x7A74},{0x2F74,0x7ACB},{0x2F75,0x7AF9},{0x2F76,0x7C73},{0x2F77,0x7CF8},{0x2F78,0x7F36},{0x2F79,0x7F51},{0x2F7A,0x7F8A},{0x2F7B,0x7FBD},{0x2F7C,0x8001},{0x2F7D,0x800C},{0x2F7E,0x8012},{0x2F7F,0x8033},{0x2F80,0x807F},{0x2F81,0x8089},{0x2F82,0x81E3},{0x2F83,0x81EA},{0x2F84,0x81F3},{0x2F85,0x81FC},{0x2F86,0x820C},{0x2F87,0x821B},{0x2F88,0x821F},{0x2F89,0x826E},{0x2F8A,0x8272},{0x2F8B,0x8278},{0x2F8C,0x864D},{0x2F8D,0x866B},{0x2F8E,0x8840},{0x2F8F,0x884C},{0x2F90,0x8863},{0x2F91,0x897E},{0x2F92,0x898B},{0x2F93,0x89D2},{0x2F94,0x8A00},{0x2F95,0x8C37},{0x2F96,0x8C46},{0x2F97,0x8C55},{0x2F98,0x8C78},{0x2F99,0x8C9D},{0x2F9A,0x8D64},{0x2F9B,0x8D70},{0x2F9C,0x8DB3},{0x2F9D,0x8EAB},{0x2F9E,0x8ECA},{0x2F9F,0x8F9B},{0x2FA0,0x8FB0},{0x2FA1,0x8FB5},{0x2FA2,0x9091},{0x2FA3,0x9149},{0x2FA4,0x91C6},{0x2FA5,0x91CC},{0x2FA6,0x91D1},{0x2FA7,0x9577},{0x2FA8,0x9580},{0x2FA9,0x961C},{0x2FAA,0x96B6},{0x2FAB,0x96B9},{0x2FAC,0x96E8},{0x2FAD,0x9751},{0x2FAE,0x975E},{0x2FAF,0x9762},{0x2FB0,0x9769},{0x2FB1,0x97CB},{0x2FB2,0x97ED},{0x2FB3,0x97F3},{0x2FB4,0x9801},{0x2FB5,0x98A8},{0x2FB6,0x98DB},{0x2FB7,0x98DF},{0x2FB8,0x9996},{0x2FB9,0x9999},{0x2FBA,0x99AC},{0x2FBB,0x9AA8},{0x2FBC,0x9AD8},{0x2FBD,0x9ADF},{0x2FBE,0x9B25},{0x2FBF,0x9B2F},{0x2FC0,0x9B32},{0x2FC1,0x9B3C},{0x2FC2,0x9B5A},{0x2FC3,0x9CE5},{0x2FC4,0x9E75},{0x2FC5,0x9E7F},{0x2FC6,0x9EA5},{0x2FC7,0x9EBB},{0x2FC8,0x9EC3},{0x2FC9,0x9ECD},{0x2FCA,0x9ED1},{0x2FCB,0x9EF9},{0x2FCC,0x9EFD},{0x2FCD,0x9F0E},{0x2FCE,0x9F13},{0x2FCF,0x9F20},{0x2FD0,0x9F3B},{0x2FD1,0x9F4A},{0x2FD2,0x9F52},{0x2FD3,0x9F8D},{0x2FD4,0x9F9C},{0x2FD5,0x9FA0}};
  auto it = std::lower_bound(std::begin(kRadicals), std::end(kRadicals), std::pair<uint16_t, uint16_t>((uint16_t)c, 0));
  return it != std::end(kRadicals) && it->first == c ? (char32_t)it->second : c;
}

// Formas de apresentação árabes -> letras básicas (o Chrome usa as formas no ToUnicode).
std::u32string arabic_unform(const std::u32string& s) {
  static const uint16_t kArabicPF[][3] = {{0xFB50,0x671,0x0},{0xFB51,0x671,0x0},{0xFB52,0x67B,0x0},{0xFB53,0x67B,0x0},{0xFB54,0x67B,0x0},{0xFB55,0x67B,0x0},{0xFB56,0x67E,0x0},{0xFB57,0x67E,0x0},{0xFB58,0x67E,0x0},{0xFB59,0x67E,0x0},{0xFB5A,0x680,0x0},{0xFB5B,0x680,0x0},{0xFB5C,0x680,0x0},{0xFB5D,0x680,0x0},{0xFB5E,0x67A,0x0},{0xFB5F,0x67A,0x0},{0xFB60,0x67A,0x0},{0xFB61,0x67A,0x0},{0xFB62,0x67F,0x0},{0xFB63,0x67F,0x0},{0xFB64,0x67F,0x0},{0xFB65,0x67F,0x0},{0xFB66,0x679,0x0},{0xFB67,0x679,0x0},{0xFB68,0x679,0x0},{0xFB69,0x679,0x0},{0xFB6A,0x6A4,0x0},{0xFB6B,0x6A4,0x0},{0xFB6C,0x6A4,0x0},{0xFB6D,0x6A4,0x0},{0xFB6E,0x6A6,0x0},{0xFB6F,0x6A6,0x0},{0xFB70,0x6A6,0x0},{0xFB71,0x6A6,0x0},{0xFB72,0x684,0x0},{0xFB73,0x684,0x0},{0xFB74,0x684,0x0},{0xFB75,0x684,0x0},{0xFB76,0x683,0x0},{0xFB77,0x683,0x0},{0xFB78,0x683,0x0},{0xFB79,0x683,0x0},{0xFB7A,0x686,0x0},{0xFB7B,0x686,0x0},{0xFB7C,0x686,0x0},{0xFB7D,0x686,0x0},{0xFB7E,0x687,0x0},{0xFB7F,0x687,0x0},{0xFB80,0x687,0x0},{0xFB81,0x687,0x0},{0xFB82,0x68D,0x0},{0xFB83,0x68D,0x0},{0xFB84,0x68C,0x0},{0xFB85,0x68C,0x0},{0xFB86,0x68E,0x0},{0xFB87,0x68E,0x0},{0xFB88,0x688,0x0},{0xFB89,0x688,0x0},{0xFB8A,0x698,0x0},{0xFB8B,0x698,0x0},{0xFB8C,0x691,0x0},{0xFB8D,0x691,0x0},{0xFB8E,0x6A9,0x0},{0xFB8F,0x6A9,0x0},{0xFB90,0x6A9,0x0},{0xFB91,0x6A9,0x0},{0xFB92,0x6AF,0x0},{0xFB93,0x6AF,0x0},{0xFB94,0x6AF,0x0},{0xFB95,0x6AF,0x0},{0xFB96,0x6B3,0x0},{0xFB97,0x6B3,0x0},{0xFB98,0x6B3,0x0},{0xFB99,0x6B3,0x0},{0xFB9A,0x6B1,0x0},{0xFB9B,0x6B1,0x0},{0xFB9C,0x6B1,0x0},{0xFB9D,0x6B1,0x0},{0xFB9E,0x6BA,0x0},{0xFB9F,0x6BA,0x0},{0xFBA0,0x6BB,0x0},{0xFBA1,0x6BB,0x0},{0xFBA2,0x6BB,0x0},{0xFBA3,0x6BB,0x0},{0xFBA4,0x6C0,0x0},{0xFBA5,0x6C0,0x0},{0xFBA6,0x6C1,0x0},{0xFBA7,0x6C1,0x0},{0xFBA8,0x6C1,0x0},{0xFBA9,0x6C1,0x0},{0xFBAA,0x6BE,0x0},{0xFBAB,0x6BE,0x0},{0xFBAC,0x6BE,0x0},{0xFBAD,0x6BE,0x0},{0xFBAE,0x6D2,0x0},{0xFBAF,0x6D2,0x0},{0xFBB0,0x6D3,0x0},{0xFBB1,0x6D3,0x0},{0xFBD3,0x6AD,0x0},{0xFBD4,0x6AD,0x0},{0xFBD5,0x6AD,0x0},{0xFBD6,0x6AD,0x0},{0xFBD7,0x6C7,0x0},{0xFBD8,0x6C7,0x0},{0xFBD9,0x6C6,0x0},{0xFBDA,0x6C6,0x0},{0xFBDB,0x6C8,0x0},{0xFBDC,0x6C8,0x0},{0xFBDD,0x6C7,0x674},{0xFBDE,0x6CB,0x0},{0xFBDF,0x6CB,0x0},{0xFBE0,0x6C5,0x0},{0xFBE1,0x6C5,0x0},{0xFBE2,0x6C9,0x0},{0xFBE3,0x6C9,0x0},{0xFBE4,0x6D0,0x0},{0xFBE5,0x6D0,0x0},{0xFBE6,0x6D0,0x0},{0xFBE7,0x6D0,0x0},{0xFBE8,0x649,0x0},{0xFBE9,0x649,0x0},{0xFBEA,0x626,0x627},{0xFBEB,0x626,0x627},{0xFBEC,0x626,0x6D5},{0xFBED,0x626,0x6D5},{0xFBEE,0x626,0x648},{0xFBEF,0x626,0x648},{0xFBF0,0x626,0x6C7},{0xFBF1,0x626,0x6C7},{0xFBF2,0x626,0x6C6},{0xFBF3,0x626,0x6C6},{0xFBF4,0x626,0x6C8},{0xFBF5,0x626,0x6C8},{0xFBF6,0x626,0x6D0},{0xFBF7,0x626,0x6D0},{0xFBF8,0x626,0x6D0},{0xFBF9,0x626,0x649},{0xFBFA,0x626,0x649},{0xFBFB,0x626,0x649},{0xFBFC,0x6CC,0x0},{0xFBFD,0x6CC,0x0},{0xFBFE,0x6CC,0x0},{0xFBFF,0x6CC,0x0},{0xFC00,0x626,0x62C},{0xFC01,0x626,0x62D},{0xFC02,0x626,0x645},{0xFC03,0x626,0x649},{0xFC04,0x626,0x64A},{0xFC05,0x628,0x62C},{0xFC06,0x628,0x62D},{0xFC07,0x628,0x62E},{0xFC08,0x628,0x645},{0xFC09,0x628,0x649},{0xFC0A,0x628,0x64A},{0xFC0B,0x62A,0x62C},{0xFC0C,0x62A,0x62D},{0xFC0D,0x62A,0x62E},{0xFC0E,0x62A,0x645},{0xFC0F,0x62A,0x649},{0xFC10,0x62A,0x64A},{0xFC11,0x62B,0x62C},{0xFC12,0x62B,0x645},{0xFC13,0x62B,0x649},{0xFC14,0x62B,0x64A},{0xFC15,0x62C,0x62D},{0xFC16,0x62C,0x645},{0xFC17,0x62D,0x62C},{0xFC18,0x62D,0x645},{0xFC19,0x62E,0x62C},{0xFC1A,0x62E,0x62D},{0xFC1B,0x62E,0x645},{0xFC1C,0x633,0x62C},{0xFC1D,0x633,0x62D},{0xFC1E,0x633,0x62E},{0xFC1F,0x633,0x645},{0xFC20,0x635,0x62D},{0xFC21,0x635,0x645},{0xFC22,0x636,0x62C},{0xFC23,0x636,0x62D},{0xFC24,0x636,0x62E},{0xFC25,0x636,0x645},{0xFC26,0x637,0x62D},{0xFC27,0x637,0x645},{0xFC28,0x638,0x645},{0xFC29,0x639,0x62C},{0xFC2A,0x639,0x645},{0xFC2B,0x63A,0x62C},{0xFC2C,0x63A,0x645},{0xFC2D,0x641,0x62C},{0xFC2E,0x641,0x62D},{0xFC2F,0x641,0x62E},{0xFC30,0x641,0x645},{0xFC31,0x641,0x649},{0xFC32,0x641,0x64A},{0xFC33,0x642,0x62D},{0xFC34,0x642,0x645},{0xFC35,0x642,0x649},{0xFC36,0x642,0x64A},{0xFC37,0x643,0x627},{0xFC38,0x643,0x62C},{0xFC39,0x643,0x62D},{0xFC3A,0x643,0x62E},{0xFC3B,0x643,0x644},{0xFC3C,0x643,0x645},{0xFC3D,0x643,0x649},{0xFC3E,0x643,0x64A},{0xFC3F,0x644,0x62C},{0xFC40,0x644,0x62D},{0xFC41,0x644,0x62E},{0xFC42,0x644,0x645},{0xFC43,0x644,0x649},{0xFC44,0x644,0x64A},{0xFC45,0x645,0x62C},{0xFC46,0x645,0x62D},{0xFC47,0x645,0x62E},{0xFC48,0x645,0x645},{0xFC49,0x645,0x649},{0xFC4A,0x645,0x64A},{0xFC4B,0x646,0x62C},{0xFC4C,0x646,0x62D},{0xFC4D,0x646,0x62E},{0xFC4E,0x646,0x645},{0xFC4F,0x646,0x649},{0xFC50,0x646,0x64A},{0xFC51,0x647,0x62C},{0xFC52,0x647,0x645},{0xFC53,0x647,0x649},{0xFC54,0x647,0x64A},{0xFC55,0x64A,0x62C},{0xFC56,0x64A,0x62D},{0xFC57,0x64A,0x62E},{0xFC58,0x64A,0x645},{0xFC59,0x64A,0x649},{0xFC5A,0x64A,0x64A},{0xFC5B,0x630,0x670},{0xFC5C,0x631,0x670},{0xFC5D,0x649,0x670},{0xFC64,0x626,0x631},{0xFC65,0x626,0x632},{0xFC66,0x626,0x645},{0xFC67,0x626,0x646},{0xFC68,0x626,0x649},{0xFC69,0x626,0x64A},{0xFC6A,0x628,0x631},{0xFC6B,0x628,0x632},{0xFC6C,0x628,0x645},{0xFC6D,0x628,0x646},{0xFC6E,0x628,0x649},{0xFC6F,0x628,0x64A},{0xFC70,0x62A,0x631},{0xFC71,0x62A,0x632},{0xFC72,0x62A,0x645},{0xFC73,0x62A,0x646},{0xFC74,0x62A,0x649},{0xFC75,0x62A,0x64A},{0xFC76,0x62B,0x631},{0xFC77,0x62B,0x632},{0xFC78,0x62B,0x645},{0xFC79,0x62B,0x646},{0xFC7A,0x62B,0x649},{0xFC7B,0x62B,0x64A},{0xFC7C,0x641,0x649},{0xFC7D,0x641,0x64A},{0xFC7E,0x642,0x649},{0xFC7F,0x642,0x64A},{0xFC80,0x643,0x627},{0xFC81,0x643,0x644},{0xFC82,0x643,0x645},{0xFC83,0x643,0x649},{0xFC84,0x643,0x64A},{0xFC85,0x644,0x645},{0xFC86,0x644,0x649},{0xFC87,0x644,0x64A},{0xFC88,0x645,0x627},{0xFC89,0x645,0x645},{0xFC8A,0x646,0x631},{0xFC8B,0x646,0x632},{0xFC8C,0x646,0x645},{0xFC8D,0x646,0x646},{0xFC8E,0x646,0x649},{0xFC8F,0x646,0x64A},{0xFC90,0x649,0x670},{0xFC91,0x64A,0x631},{0xFC92,0x64A,0x632},{0xFC93,0x64A,0x645},{0xFC94,0x64A,0x646},{0xFC95,0x64A,0x649},{0xFC96,0x64A,0x64A},{0xFC97,0x626,0x62C},{0xFC98,0x626,0x62D},{0xFC99,0x626,0x62E},{0xFC9A,0x626,0x645},{0xFC9B,0x626,0x647},{0xFC9C,0x628,0x62C},{0xFC9D,0x628,0x62D},{0xFC9E,0x628,0x62E},{0xFC9F,0x628,0x645},{0xFCA0,0x628,0x647},{0xFCA1,0x62A,0x62C},{0xFCA2,0x62A,0x62D},{0xFCA3,0x62A,0x62E},{0xFCA4,0x62A,0x645},{0xFCA5,0x62A,0x647},{0xFCA6,0x62B,0x645},{0xFCA7,0x62C,0x62D},{0xFCA8,0x62C,0x645},{0xFCA9,0x62D,0x62C},{0xFCAA,0x62D,0x645},{0xFCAB,0x62E,0x62C},{0xFCAC,0x62E,0x645},{0xFCAD,0x633,0x62C},{0xFCAE,0x633,0x62D},{0xFCAF,0x633,0x62E},{0xFCB0,0x633,0x645},{0xFCB1,0x635,0x62D},{0xFCB2,0x635,0x62E},{0xFCB3,0x635,0x645},{0xFCB4,0x636,0x62C},{0xFCB5,0x636,0x62D},{0xFCB6,0x636,0x62E},{0xFCB7,0x636,0x645},{0xFCB8,0x637,0x62D},{0xFCB9,0x638,0x645},{0xFCBA,0x639,0x62C},{0xFCBB,0x639,0x645},{0xFCBC,0x63A,0x62C},{0xFCBD,0x63A,0x645},{0xFCBE,0x641,0x62C},{0xFCBF,0x641,0x62D},{0xFCC0,0x641,0x62E},{0xFCC1,0x641,0x645},{0xFCC2,0x642,0x62D},{0xFCC3,0x642,0x645},{0xFCC4,0x643,0x62C},{0xFCC5,0x643,0x62D},{0xFCC6,0x643,0x62E},{0xFCC7,0x643,0x644},{0xFCC8,0x643,0x645},{0xFCC9,0x644,0x62C},{0xFCCA,0x644,0x62D},{0xFCCB,0x644,0x62E},{0xFCCC,0x644,0x645},{0xFCCD,0x644,0x647},{0xFCCE,0x645,0x62C},{0xFCCF,0x645,0x62D},{0xFCD0,0x645,0x62E},{0xFCD1,0x645,0x645},{0xFCD2,0x646,0x62C},{0xFCD3,0x646,0x62D},{0xFCD4,0x646,0x62E},{0xFCD5,0x646,0x645},{0xFCD6,0x646,0x647},{0xFCD7,0x647,0x62C},{0xFCD8,0x647,0x645},{0xFCD9,0x647,0x670},{0xFCDA,0x64A,0x62C},{0xFCDB,0x64A,0x62D},{0xFCDC,0x64A,0x62E},{0xFCDD,0x64A,0x645},{0xFCDE,0x64A,0x647},{0xFCDF,0x626,0x645},{0xFCE0,0x626,0x647},{0xFCE1,0x628,0x645},{0xFCE2,0x628,0x647},{0xFCE3,0x62A,0x645},{0xFCE4,0x62A,0x647},{0xFCE5,0x62B,0x645},{0xFCE6,0x62B,0x647},{0xFCE7,0x633,0x645},{0xFCE8,0x633,0x647},{0xFCE9,0x634,0x645},{0xFCEA,0x634,0x647},{0xFCEB,0x643,0x644},{0xFCEC,0x643,0x645},{0xFCED,0x644,0x645},{0xFCEE,0x646,0x645},{0xFCEF,0x646,0x647},{0xFCF0,0x64A,0x645},{0xFCF1,0x64A,0x647},{0xFCF5,0x637,0x649},{0xFCF6,0x637,0x64A},{0xFCF7,0x639,0x649},{0xFCF8,0x639,0x64A},{0xFCF9,0x63A,0x649},{0xFCFA,0x63A,0x64A},{0xFCFB,0x633,0x649},{0xFCFC,0x633,0x64A},{0xFCFD,0x634,0x649},{0xFCFE,0x634,0x64A},{0xFCFF,0x62D,0x649},{0xFD00,0x62D,0x64A},{0xFD01,0x62C,0x649},{0xFD02,0x62C,0x64A},{0xFD03,0x62E,0x649},{0xFD04,0x62E,0x64A},{0xFD05,0x635,0x649},{0xFD06,0x635,0x64A},{0xFD07,0x636,0x649},{0xFD08,0x636,0x64A},{0xFD09,0x634,0x62C},{0xFD0A,0x634,0x62D},{0xFD0B,0x634,0x62E},{0xFD0C,0x634,0x645},{0xFD0D,0x634,0x631},{0xFD0E,0x633,0x631},{0xFD0F,0x635,0x631},{0xFD10,0x636,0x631},{0xFD11,0x637,0x649},{0xFD12,0x637,0x64A},{0xFD13,0x639,0x649},{0xFD14,0x639,0x64A},{0xFD15,0x63A,0x649},{0xFD16,0x63A,0x64A},{0xFD17,0x633,0x649},{0xFD18,0x633,0x64A},{0xFD19,0x634,0x649},{0xFD1A,0x634,0x64A},{0xFD1B,0x62D,0x649},{0xFD1C,0x62D,0x64A},{0xFD1D,0x62C,0x649},{0xFD1E,0x62C,0x64A},{0xFD1F,0x62E,0x649},{0xFD20,0x62E,0x64A},{0xFD21,0x635,0x649},{0xFD22,0x635,0x64A},{0xFD23,0x636,0x649},{0xFD24,0x636,0x64A},{0xFD25,0x634,0x62C},{0xFD26,0x634,0x62D},{0xFD27,0x634,0x62E},{0xFD28,0x634,0x645},{0xFD29,0x634,0x631},{0xFD2A,0x633,0x631},{0xFD2B,0x635,0x631},{0xFD2C,0x636,0x631},{0xFD2D,0x634,0x62C},{0xFD2E,0x634,0x62D},{0xFD2F,0x634,0x62E},{0xFD30,0x634,0x645},{0xFD31,0x633,0x647},{0xFD32,0x634,0x647},{0xFD33,0x637,0x645},{0xFD34,0x633,0x62C},{0xFD35,0x633,0x62D},{0xFD36,0x633,0x62E},{0xFD37,0x634,0x62C},{0xFD38,0x634,0x62D},{0xFD39,0x634,0x62E},{0xFD3A,0x637,0x645},{0xFD3B,0x638,0x645},{0xFD3C,0x627,0x64B},{0xFD3D,0x627,0x64B},{0xFE71,0x640,0x64B},{0xFE77,0x640,0x64E},{0xFE79,0x640,0x64F},{0xFE7B,0x640,0x650},{0xFE7D,0x640,0x651},{0xFE7F,0x640,0x652},{0xFE80,0x621,0x0},{0xFE81,0x622,0x0},{0xFE82,0x622,0x0},{0xFE83,0x623,0x0},{0xFE84,0x623,0x0},{0xFE85,0x624,0x0},{0xFE86,0x624,0x0},{0xFE87,0x625,0x0},{0xFE88,0x625,0x0},{0xFE89,0x626,0x0},{0xFE8A,0x626,0x0},{0xFE8B,0x626,0x0},{0xFE8C,0x626,0x0},{0xFE8D,0x627,0x0},{0xFE8E,0x627,0x0},{0xFE8F,0x628,0x0},{0xFE90,0x628,0x0},{0xFE91,0x628,0x0},{0xFE92,0x628,0x0},{0xFE93,0x629,0x0},{0xFE94,0x629,0x0},{0xFE95,0x62A,0x0},{0xFE96,0x62A,0x0},{0xFE97,0x62A,0x0},{0xFE98,0x62A,0x0},{0xFE99,0x62B,0x0},{0xFE9A,0x62B,0x0},{0xFE9B,0x62B,0x0},{0xFE9C,0x62B,0x0},{0xFE9D,0x62C,0x0},{0xFE9E,0x62C,0x0},{0xFE9F,0x62C,0x0},{0xFEA0,0x62C,0x0},{0xFEA1,0x62D,0x0},{0xFEA2,0x62D,0x0},{0xFEA3,0x62D,0x0},{0xFEA4,0x62D,0x0},{0xFEA5,0x62E,0x0},{0xFEA6,0x62E,0x0},{0xFEA7,0x62E,0x0},{0xFEA8,0x62E,0x0},{0xFEA9,0x62F,0x0},{0xFEAA,0x62F,0x0},{0xFEAB,0x630,0x0},{0xFEAC,0x630,0x0},{0xFEAD,0x631,0x0},{0xFEAE,0x631,0x0},{0xFEAF,0x632,0x0},{0xFEB0,0x632,0x0},{0xFEB1,0x633,0x0},{0xFEB2,0x633,0x0},{0xFEB3,0x633,0x0},{0xFEB4,0x633,0x0},{0xFEB5,0x634,0x0},{0xFEB6,0x634,0x0},{0xFEB7,0x634,0x0},{0xFEB8,0x634,0x0},{0xFEB9,0x635,0x0},{0xFEBA,0x635,0x0},{0xFEBB,0x635,0x0},{0xFEBC,0x635,0x0},{0xFEBD,0x636,0x0},{0xFEBE,0x636,0x0},{0xFEBF,0x636,0x0},{0xFEC0,0x636,0x0},{0xFEC1,0x637,0x0},{0xFEC2,0x637,0x0},{0xFEC3,0x637,0x0},{0xFEC4,0x637,0x0},{0xFEC5,0x638,0x0},{0xFEC6,0x638,0x0},{0xFEC7,0x638,0x0},{0xFEC8,0x638,0x0},{0xFEC9,0x639,0x0},{0xFECA,0x639,0x0},{0xFECB,0x639,0x0},{0xFECC,0x639,0x0},{0xFECD,0x63A,0x0},{0xFECE,0x63A,0x0},{0xFECF,0x63A,0x0},{0xFED0,0x63A,0x0},{0xFED1,0x641,0x0},{0xFED2,0x641,0x0},{0xFED3,0x641,0x0},{0xFED4,0x641,0x0},{0xFED5,0x642,0x0},{0xFED6,0x642,0x0},{0xFED7,0x642,0x0},{0xFED8,0x642,0x0},{0xFED9,0x643,0x0},{0xFEDA,0x643,0x0},{0xFEDB,0x643,0x0},{0xFEDC,0x643,0x0},{0xFEDD,0x644,0x0},{0xFEDE,0x644,0x0},{0xFEDF,0x644,0x0},{0xFEE0,0x644,0x0},{0xFEE1,0x645,0x0},{0xFEE2,0x645,0x0},{0xFEE3,0x645,0x0},{0xFEE4,0x645,0x0},{0xFEE5,0x646,0x0},{0xFEE6,0x646,0x0},{0xFEE7,0x646,0x0},{0xFEE8,0x646,0x0},{0xFEE9,0x647,0x0},{0xFEEA,0x647,0x0},{0xFEEB,0x647,0x0},{0xFEEC,0x647,0x0},{0xFEED,0x648,0x0},{0xFEEE,0x648,0x0},{0xFEEF,0x649,0x0},{0xFEF0,0x649,0x0},{0xFEF1,0x64A,0x0},{0xFEF2,0x64A,0x0},{0xFEF3,0x64A,0x0},{0xFEF4,0x64A,0x0},{0xFEF5,0x644,0x622},{0xFEF6,0x644,0x622},{0xFEF7,0x644,0x623},{0xFEF8,0x644,0x623},{0xFEF9,0x644,0x625},{0xFEFA,0x644,0x625},{0xFEFB,0x644,0x627},{0xFEFC,0x644,0x627}};
  std::u32string o;
  for (char32_t c : s) {
    if (c < 0xFB50 || c > 0xFEFF) {
      o += c;
      continue;
    }
    auto it = std::lower_bound(std::begin(kArabicPF), std::end(kArabicPF), c,
                               [](const uint16_t* e, char32_t v) { return e[0] < v; });
    if (it != std::end(kArabicPF) && (*it)[0] == c) {
      o += (char32_t)(*it)[1];
      if ((*it)[2]) o += (char32_t)(*it)[2];
    } else {
      o += c;
    }
  }
  return o;
}

// Níveis bidi simplificados (UAX#9: fortes, números e neutros) de uma sequência.
std::vector<int> bidi_levels(const std::vector<char32_t>& u, bool rtl_base) {
  size_t n = u.size();
  int base = rtl_base ? 1 : 0;
  std::vector<int> lev(n, -1);
  for (size_t i = 0; i < n; ++i) {
    char32_t c = u[i];
    if (is_rtl(c)) lev[i] = 1;
    else if (is_ltr_strong(c)) lev[i] = rtl_base ? 2 : 0;
    else if (c >= U'0' && c <= U'9') lev[i] = rtl_base ? 2 : 0;
  }
  // em parágrafo da esquerda para a direita, números junto de texto RTL ficam no nível 2
  if (!rtl_base)
    for (size_t i = 0; i < n; ++i)
      if (u[i] >= U'0' && u[i] <= U'9') {
        int p = -1;
        for (size_t k = i; k-- > 0;)
          if (lev[k] >= 0 && !(u[k] >= U'0' && u[k] <= U'9')) {
            p = lev[k];
            break;
          }
        if (p == 1) lev[i] = 2;
      }
  for (size_t i = 0; i < n;) {
    if (lev[i] >= 0) {
      ++i;
      continue;
    }
    size_t j = i;
    while (j < n && lev[j] < 0) ++j;
    int p = i > 0 ? lev[i - 1] : base, q = j < n ? lev[j] : base;
    int pd = p % 2, qd = q % 2;
    int v = pd == qd ? (pd ? 1 : (base == 1 ? (p == 2 && q == 2 ? 2 : 1) : 0)) : base;
    for (size_t k = i; k < j; ++k) lev[k] = v;
    i = j;
  }
  return lev;
}

// Reverte trechos (regra L2). Aplicada do nível maior ao menor converte ordem
// lógica em visual; do menor ao maior, visual em lógica.
void bidi_reverse(std::vector<int>& order, const std::vector<int>& lev, bool to_visual) {
  int mx = 0;
  for (int l : lev) mx = std::max(mx, l);
  for (int step = 0; step < mx; ++step) {
    int lv = to_visual ? mx - step : step + 1;
    for (size_t i = 0; i < order.size();) {
      if (lev[(size_t)order[i]] < lv) {
        ++i;
        continue;
      }
      size_t j = i;
      while (j < order.size() && lev[(size_t)order[j]] >= lv) ++j;
      std::reverse(order.begin() + (long)i, order.begin() + (long)j);
      i = j;
    }
  }
}

bool is_cjk(char32_t c) {
  return (c >= 0x2E80 && c <= 0x9FFF) || (c >= 0xF900 && c <= 0xFAFF) || (c >= 0xFF00 && c <= 0xFFEF) ||
         (c >= 0x20000 && c <= 0x3FFFF) || (c >= 0x3000 && c <= 0x303F);
}

// Não pode começar linha (kinsoku): pontuação de fechamento, pequenos kana…
bool no_line_start(char32_t c) {
  static const std::u32string S = U"、。，．,.)]}）］｝〕〉》」』】〙〗〟’”｠»ヽヾーァィゥェォッャュョヮヵヶぁぃぅぇぉっゃゅょゎゕゖㇰㇱㇲㇳㇴㇵㇶㇷㇸㇹㇺㇻㇼㇽㇾㇿ々〻‐゠–〜？！?!‼⁇⁈⁉・：；:;/";
  return S.find(c) != std::u32string::npos;
}
// Não pode terminar linha: pontuação de abertura.
bool no_line_end(char32_t c) {
  static const std::u32string S = U"([{（［｛〔〈《「『【〘〖〝‘“｟«";
  return S.find(c) != std::u32string::npos;
}

bool is_space(char32_t c) { return c == ' ' || c == 0xA0 || c == '\t' || (c >= 0x2000 && c <= 0x200B) || c == 0x3000; }

std::u32string glyph_text(const GlyphRec& g) { return g.uni; }

double median(std::vector<double> v) {
  if (v.empty()) return 0;
  std::sort(v.begin(), v.end());
  return v[v.size() / 2];
}

void finish_line(Analysis& a, Line& L) {
  L.x0 = 1e18, L.x1 = -1e18, L.asc = 0, L.desc = 0;
  std::vector<double> sizes;
  for (int gi : L.g) {
    auto& g = a.glyphs[(size_t)gi];
    if (g.dup) continue;
    L.x0 = std::min(L.x0, g.x);
    if (!(g.uni.size() == 1 && is_space(g.uni[0]))) L.x1 = std::max(L.x1, g.x + g.adv);
    L.asc = std::max(L.asc, g.asc);
    L.desc = std::min(L.desc, g.desc);
    sizes.push_back(g.size);
  }
  if (L.x1 < L.x0) L.x1 = L.x0;
  L.size = median(sizes);
}

// Texto de uma linha (com espaços sintéticos onde há lacunas).
std::u32string line_text(const Analysis& a, const Line& L, std::vector<int>* owner) {
  std::u32string s;
  const GlyphRec* prev = nullptr;
  for (int gi : L.g) {
    auto& g = a.glyphs[(size_t)gi];
    if (g.dup || g.marker) continue;
    if (prev) {
      double gap = g.x - (prev->x + prev->adv);
      bool sp_prev = !prev->uni.empty() && is_space(prev->uni.back());
      bool sp_cur = !g.uni.empty() && is_space(g.uni[0]);
      if (gap > 0.2 * std::max(g.size, prev->size) && !sp_prev && !sp_cur) {
        s += U' ';
        if (owner) owner->push_back(-1);
      }
    }
    for (char32_t c : g.uni) {
      s += is_space(c) ? U' ' : (c == 0xAD ? U'-' : c);  // hífen condicional desenhado = hífen  // inclui U+00A0: muitos PDFs usam "nbspace" como espaço comum
      if (owner) owner->push_back(gi);
    }
    prev = &g;
  }
  // texto da direita para a esquerda: a página guarda a ordem visual
  bool any_rtl = false;
  int nr = 0, nl = 0;
  for (char32_t c : s) {
    if (is_rtl(c)) any_rtl = true, ++nr;
    else if (is_ltr_strong(c)) ++nl;
  }
  if (any_rtl) {
    std::vector<int> own;
    if (owner) own = *owner;
    else own.assign(s.size(), -2);
    // unidades: caracteres do mesmo glifo ficam juntos
    std::vector<std::pair<size_t, size_t>> units;
    for (size_t i = 0; i < s.size();) {
      size_t j = i + 1;
      if (own[i] >= 0)
        while (j < s.size() && own[j] == own[i]) ++j;
      units.push_back({i, j});
      i = j;
    }
    std::vector<char32_t> rep_ch;
    for (auto& u : units) rep_ch.push_back(s[u.first]);
    bool rtl_base = nr >= nl;
    auto lev = bidi_levels(rep_ch, rtl_base);
    std::vector<int> order(units.size());
    for (size_t i = 0; i < order.size(); ++i) order[i] = (int)i;
    bidi_reverse(order, lev, false);
    std::u32string t;
    std::vector<int> o2;
    for (int k : order)
      for (size_t i = units[(size_t)k].first; i < units[(size_t)k].second; ++i) t += s[i], o2.push_back(own[i]);
    s = t;
    if (owner) *owner = o2;
    while (!s.empty() && s.front() == U' ') {
      s.erase(s.begin());
      if (owner) owner->erase(owner->begin());
    }
  }
  while (!s.empty() && s.back() == U' ') {
    s.pop_back();
    if (owner) owner->pop_back();
  }
  return s;
}

// Tabelas: linhas de grade (traços retos ou retângulos finos) que se cruzam
// formam uma grade; cada célula (com mesclagens) vira uma área de texto.
void detect_tables(Analysis& a) {
  struct Rule {
    bool h;
    double c, a0, a1;
    int op;
  };
  std::vector<Rule> rules;
  auto add = [&](bool h, double c, double a0, double a1, int op) {
    if (a1 - a0 > 3) rules.push_back({h, c, a0, a1, op});
  };
  for (auto& p : a.paths) {
    if (p.clip || p.curves) continue;
    if (p.stroke) {
      for (auto& l : p.lines) {
        if (std::fabs(l[1] - l[3]) < 0.6)
          add(true, (l[1] + l[3]) / 2, std::min(l[0], l[2]), std::max(l[0], l[2]), p.paint_op);
        else if (std::fabs(l[0] - l[2]) < 0.6)
          add(false, (l[0] + l[2]) / 2, std::min(l[1], l[3]), std::max(l[1], l[3]), p.paint_op);
      }
      for (auto& r : p.rects)
        if (r.x1 - r.x0 > 3 && r.y1 - r.y0 > 3) {
          add(true, r.y0, r.x0, r.x1, p.paint_op), add(true, r.y1, r.x0, r.x1, p.paint_op);
          add(false, r.x0, r.y0, r.y1, p.paint_op), add(false, r.x1, r.y0, r.y1, p.paint_op);
        }
    }
    if (p.fill && !p.stroke) {
      for (auto& r : p.rects) {
        double w = r.x1 - r.x0, h = r.y1 - r.y0;
        if (h <= 2.5 && w >= 3 * h) add(true, (r.y0 + r.y1) / 2, r.x0, r.x1, p.paint_op);
        else if (w <= 2.5 && h >= 3 * w) add(false, (r.x0 + r.x1) / 2, r.y0, r.y1, p.paint_op);
      }
    }
    if (rules.size() > 4000) return;
  }
  size_t n = rules.size();
  if (n < 4) return;
  std::vector<int> par(n);
  for (size_t i = 0; i < n; ++i) par[i] = (int)i;
  std::function<int(int)> find = [&](int x) { return par[(size_t)x] == x ? x : par[(size_t)x] = find(par[(size_t)x]); };
  const double T = 2.0;
  for (size_t i = 0; i < n; ++i)
    for (size_t j = i + 1; j < n; ++j) {
      auto& p = rules[i];
      auto& q = rules[j];
      bool hit;
      if (p.h != q.h) {
        auto& H = p.h ? p : q;
        auto& V = p.h ? q : p;
        hit = V.c >= H.a0 - T && V.c <= H.a1 + T && H.c >= V.a0 - T && H.c <= V.a1 + T;
      } else {
        hit = std::fabs(p.c - q.c) < 1.0 && p.a0 <= q.a1 + T && q.a0 <= p.a1 + T;
      }
      if (hit) par[(size_t)find((int)i)] = find((int)j);
    }
  std::map<int, std::vector<int>> comp;
  for (size_t i = 0; i < n; ++i) comp[find((int)i)].push_back((int)i);
  auto cluster = [](std::vector<double> v) {
    std::sort(v.begin(), v.end());
    std::vector<double> o;
    for (double x : v)
      if (o.empty() || x - o.back() > 1.5) o.push_back(x);
    return o;
  };
  for (auto& [root, idx] : comp) {
    (void)root;
    std::vector<double> hy, vx;
    for (int k : idx) (rules[(size_t)k].h ? hy : vx).push_back(rules[(size_t)k].c);
    auto ys = cluster(hy), xs = cluster(vx);
    if (ys.size() < 2 || xs.size() < 2 || (ys.size() - 1) * (xs.size() - 1) < 2) continue;
    if ((ys.size() - 1) * (xs.size() - 1) > 4000) continue;
    std::reverse(ys.begin(), ys.end());  // de cima para baixo
    size_t R_ = ys.size() - 1, C_ = xs.size() - 1;
    auto has_v = [&](double x, double ya, double yb) {  // separador vertical em x cobrindo (yb, ya)
      double m = (ya + yb) / 2;
      for (int k : idx) {
        auto& r = rules[(size_t)k];
        if (!r.h && std::fabs(r.c - x) < 1.5 && r.a0 <= m && r.a1 >= m) return true;
      }
      return false;
    };
    auto has_h = [&](double y, double xa, double xb) {
      double m = (xa + xb) / 2;
      for (int k : idx) {
        auto& r = rules[(size_t)k];
        if (r.h && std::fabs(r.c - y) < 1.5 && r.a0 <= m && r.a1 >= m) return true;
      }
      return false;
    };
    // grade sem bordas externas completas não é tabela
    if (!has_v(xs.front(), ys.front(), ys.back()) && !has_v(xs.back(), ys.front(), ys.back())) continue;
    std::vector<int> gp(R_ * C_);
    for (size_t i = 0; i < gp.size(); ++i) gp[i] = (int)i;
    std::function<int(int)> gf = [&](int x) { return gp[(size_t)x] == x ? x : gp[(size_t)x] = gf(gp[(size_t)x]); };
    for (size_t r = 0; r < R_; ++r)
      for (size_t c = 0; c < C_; ++c) {
        if (c + 1 < C_ && !has_v(xs[c + 1], ys[r], ys[r + 1])) gp[(size_t)gf((int)(r * C_ + c))] = gf((int)(r * C_ + c + 1));
        if (r + 1 < R_ && !has_h(ys[r + 1], xs[c], xs[c + 1])) gp[(size_t)gf((int)(r * C_ + c))] = gf((int)((r + 1) * C_ + c));
      }
    Table t;
    t.xs = xs, t.ys = ys;
    t.box = R{xs.front(), ys.back(), xs.back(), ys.front()};
    int ti = (int)a.tables.size();
    std::map<int, int> cell_of;
    for (size_t r = 0; r < R_; ++r)
      for (size_t c = 0; c < C_; ++c) {
        int g = gf((int)(r * C_ + c));
        auto it = cell_of.find(g);
        if (it == cell_of.end()) {
          Cell ce;
          ce.table = ti;
          ce.r0 = ce.r1 = (int)r, ce.c0 = ce.c1 = (int)c;
          ce.box = R{xs[c], ys[r + 1], xs[c + 1], ys[r]};
          cell_of[g] = (int)a.cells.size();
          a.cells.push_back(ce);
        } else {
          auto& ce = a.cells[(size_t)it->second];
          ce.r1 = std::max(ce.r1, (int)r), ce.c1 = std::max(ce.c1, (int)c);
          ce.box.add(xs[c], ys[r + 1]), ce.box.add(xs[c + 1], ys[r]);
        }
      }
    a.tables.push_back(t);
    for (int k : idx) a.rule_ops.insert(rules[(size_t)k].op);
  }
  if (a.cells.empty()) return;
  // glifos nas células
  std::vector<double> pads;
  for (auto& g : a.glyphs) {
    // texto de caixa de texto: a caixa manda, não a tabela/gráfico que está por baixo
    if (g.mark >= 0) {
      auto mi = a.marks.find(g.mark);
      if (mi != a.marks.end() && mi->second.tbw > 0) continue;
    }
    double cx = g.x + g.adv / 2, cy = g.y + 0.3 * g.size;
    for (size_t k = 0; k < a.cells.size(); ++k) {
      auto& b = a.cells[k].box;
      if (cx > b.x0 && cx < b.x1 && cy > b.y0 && cy < b.y1) {
        g.cell = (int)k;
        if (!(g.uni.size() == 1 && is_space(g.uni[0]))) pads.push_back(g.x - b.x0);
        break;
      }
    }
  }
  // margem interna: menor distância do texto à borda esquerda, por tabela
  std::vector<double> mn(a.tables.size(), 1e18);
  for (auto& g : a.glyphs)
    if (g.cell >= 0 && !(g.uni.size() == 1 && is_space(g.uni[0]))) {
      auto& c = a.cells[(size_t)g.cell];
      mn[(size_t)c.table] = std::min(mn[(size_t)c.table], g.x - c.box.x0);
    }
  for (size_t t = 0; t < a.tables.size(); ++t)
    a.tables[t].pad = mn[t] < 1e17 ? std::clamp(mn[t], 0.5, 12.0) : 2.0;
}

void build_lines(Analysis& a) {
  // repetições (negrito falso: o mesmo glifo desenhado de novo quase no mesmo lugar)
  for (size_t i = 1; i < a.glyphs.size(); ++i) {
    auto& g = a.glyphs[i];
    for (size_t j = i > 6 ? i - 6 : 0; j < i; ++j) {
      auto& h = a.glyphs[j];
      if (!h.dup && h.uni == g.uni && h.bytes == g.bytes && std::fabs(h.x - g.x) < 0.12 * g.size &&
          std::fabs(h.y - g.y) < 0.12 * g.size && h.op != g.op) {
        g.dup = true;
        break;
      }
    }
  }
  std::vector<Line> lines;
  for (size_t i = 0; i < a.glyphs.size(); ++i) {
    auto& g = a.glyphs[i];
    bool joined = false;
    if (!lines.empty()) {
      Line& L = lines.back();
      auto& last = a.glyphs[(size_t)L.g.back()];
      double s = std::max(g.size, last.size);
      bool same_class = (L.reason == nullptr) == (g.reason == nullptr) && L.mark == g.mark && L.cell == g.cell;
      double end = last.x + last.adv;
      if (same_class && std::fabs(g.y - L.y) < 0.3 * s && g.size < 2.5 * last.size && last.size < 2.5 * g.size &&
          g.x > end - 0.6 * s && g.x - end < (L.mark >= 0 ? 1e9 : 2.2 * s)) {
        L.g.push_back((int)i);
        if (!L.reason && g.reason) L.reason = g.reason;
        joined = true;
      }
    }
    if (!joined) {
      Line L;
      L.g.push_back((int)i);
      L.y = g.y;
      L.reason = g.reason;
      L.mark = g.mark;
      L.cell = g.cell;
      lines.push_back(L);
    }
  }
  // junta pedaços da mesma linha emitidos fora de ordem
  std::vector<bool> gone(lines.size(), false);
  for (size_t i = 0; i < lines.size(); ++i) {
    finish_line(a, lines[i]);
  }
  for (size_t i = 1; i < lines.size(); ++i) {
    for (size_t j = i > 12 ? i - 12 : 0; j < i; ++j) {
      if (gone[j]) continue;
      Line& A = lines[j];
      Line& B = lines[i];
      double s = std::max(A.size, B.size);
      if (A.mark != B.mark || (A.reason == nullptr) != (B.reason == nullptr) || A.mark >= 0 || A.cell != B.cell) continue;
      if (std::fabs(A.y - B.y) > 0.3 * s) continue;
      double gap = B.x0 >= A.x1 ? B.x0 - A.x1 : (A.x0 >= B.x1 ? A.x0 - B.x1 : -1);
      if (gap < -0.5 * s || gap > 2.2 * s) continue;
      A.g.insert(A.g.end(), B.g.begin(), B.g.end());
      if (!A.reason) A.reason = B.reason;
      std::stable_sort(A.g.begin(), A.g.end(), [&](int p, int q) { return a.glyphs[(size_t)p].x < a.glyphs[(size_t)q].x; });
      finish_line(a, A);
      gone[i] = true;
      break;
    }
  }
  for (size_t i = 0; i < lines.size(); ++i)
    if (!gone[i]) a.lines.push_back(std::move(lines[i]));
}

double word_width_first(const Analysis& a, const Line& L) {
  // largura da primeira palavra da linha
  double x0 = 1e18, x1 = -1e18;
  for (int gi : L.g) {
    auto& g = a.glyphs[(size_t)gi];
    if (g.dup) continue;
    if (!g.uni.empty() && is_space(g.uni[0])) {
      if (x1 > x0) break;
      continue;
    }
    if (x1 > x0 && g.x - x1 > 0.2 * g.size) break;
    x0 = std::min(x0, g.x);
    x1 = std::max(x1, g.x + g.adv);
  }
  return x1 > x0 ? x1 - x0 : 0;
}

int detect_align(const Analysis& a, const Block& b) {
  size_t n = b.lines.size();
  if (n < 2) return AL_LEFT;
  double s = b.size;
  double tol = std::max(1.0, 0.35 * s);
  std::vector<double> lefts, rights, centers;
  for (size_t i = 0; i < n; ++i) {
    auto& L = a.lines[(size_t)b.lines[i]];
    if (i > 0 || b.indent < 0.5) lefts.push_back(i == 0 && b.mkind > 0 ? b.tx : L.x0);
    if (i + 1 < n) rights.push_back(L.x1);
    centers.push_back((L.x0 + L.x1) / 2);
  }
  auto spread = [](const std::vector<double>& v) {
    if (v.empty()) return 0.0;
    auto mm = std::minmax_element(v.begin(), v.end());
    return *mm.second - *mm.first;
  };
  bool left = spread(lefts) < tol;
  bool right_ok = true;
  for (double r : rights)
    if (b.x1 - r > tol) right_ok = false;
  auto& last = a.lines[(size_t)b.lines.back()];
  if (left && right_ok) {
    if (n >= 3) return AL_JUSTIFY;
    // 2 linhas: justificado se o espaço entre palavras da 1ª for largo
    auto& L = a.lines[(size_t)b.lines[0]];
    int spaces = 0;
    double sw = 0;
    const GlyphRec* prev = nullptr;
    for (int gi : L.g) {
      auto& g = a.glyphs[(size_t)gi];
      if (prev && !g.uni.empty() && !is_space(g.uni[0]) && !prev->uni.empty() && is_space(prev->uni[0]))
        ++spaces, sw += g.x - prev->x;
      prev = &g;
    }
    (void)sw;
    double extra = 0;
    int ns = 0;
    for (size_t k = 0; k + 1 < L.g.size(); ++k) {
      auto& g = a.glyphs[(size_t)L.g[k]];
      auto& h = a.glyphs[(size_t)L.g[k + 1]];
      if (g.uni.size() == 1 && is_space(g.uni[0]) && !(h.uni.size() == 1 && is_space(h.uni[0])))
        extra += h.x - (g.x + g.adv), ++ns;
    }
    if (spaces > 0 && ns > 0 && extra / ns > 0.04 * s) return AL_JUSTIFY;
    return AL_LEFT;
  }
  if (left) return AL_LEFT;
  std::vector<double> all_r;
  for (size_t i = 0; i < n; ++i) all_r.push_back(a.lines[(size_t)b.lines[i]].x1);
  if (spread(all_r) < tol) return AL_RIGHT;
  if (spread(centers) < tol) return AL_CENTER;
  (void)last;
  return AL_LEFT;
}

bool is_bullet(char32_t c) {
  switch (c) {
    case 0x2022: case 0x25E6: case 0x25AA: case 0x25AB: case 0x25A0: case 0x25A1: case 0x25CF: case 0x25CB:
    case 0x2023: case 0x2043: case 0x2219: case 0x00B7: case 0x27A2: case 0x2713: case 0x2714: case 0x25C6:
    case 0x25C7: case 0x25B8: case 0x25BA: case 0x2192: case 0x2013: case 0x2014: case U'-': case U'*': case U'>':
    case 0xF0B7: case 0xF0A7: case 0xF076: case 0xF0D8: case 0xF0FC: case 0xF0A8: case 0xF06E: case 0xF0E0: case 0xF0FB:
      return true;
    default:
      return c >= 0xF000 && c <= 0xF0FF;  // fontes de símbolos (Wingdings/Symbol/OpenSymbol)
  }
}

// Marcador numérico no começo: "12." "3)" "(4)" "a." "b)" "iv." -> tamanho, ou 0.
size_t number_marker(const std::u32string& t) {
  size_t i = 0;
  bool paren = !t.empty() && t[0] == U'(';
  if (paren) ++i;
  size_t st = i;
  while (i < t.size() && i - st < 3 && t[i] >= U'0' && t[i] <= U'9') ++i;
  if (i == st) {
    auto low = [](char32_t c) { return c | 0x20; };
    while (i < t.size() && i - st < 5 && std::u32string(U"ivxlc").find((char32_t)low(t[i])) != std::u32string::npos) ++i;
    if (i == st && i < t.size() && ((t[i] >= U'a' && t[i] <= U'z') || (t[i] >= U'A' && t[i] <= U'Z'))) ++i;
    if (i == st) return 0;
  }
  if (i >= t.size()) return 0;
  if (paren) return t[i] == U')' ? i + 1 : 0;
  // vários níveis: "1.2."
  if (t[i] == U'.' && i + 1 < t.size() && t[i + 1] >= U'0' && t[i + 1] <= U'9') {
    size_t j = i + 1;
    while (j < t.size() && ((t[j] >= U'0' && t[j] <= U'9') || t[j] == U'.')) ++j;
    return j;
  }
  return (t[i] == U'.' || t[i] == U')') ? i + 1 : 0;
}

// Itens de lista: marcador (glifo, número ou desenho) seguido de espaço.
void detect_lists(Analysis& a) {
  for (auto& L : a.lines) {
    if (L.reason || L.g.empty()) continue;
    std::vector<int> owner;
    std::u32string t = line_text(a, L, &owner);
    if (t.size() < 2) continue;
    size_t n = 0;
    int kind = 0;
    if (is_bullet(t[0]) && t[1] == U' ')
      n = 1, kind = 1;
    else if ((n = number_marker(t)) > 0 && n < t.size() && t[n] == U' ')
      kind = 2;
    if (kind) {
      size_t k = n;
      while (k < t.size() && t[k] == U' ') ++k;
      if (k >= t.size() || owner[k] < 0) continue;
      auto& first = a.glyphs[(size_t)owner[k]];
      // fim do marcador
      double mend = -1e18;
      for (size_t i = 0; i < n; ++i)
        if (owner[i] >= 0) mend = std::max(mend, a.glyphs[(size_t)owner[i]].x + a.glyphs[(size_t)owner[i]].adv);
      double gap = first.x - mend;
      // travessão/hífen/asterisco só com recuo visível (tab), não "- texto" corrido
      if (kind == 1 && (t[0] == U'-' || t[0] == U'*' || t[0] == U'>' || t[0] == 0x2013 || t[0] == 0x2014) &&
          gap < 0.6 * L.size)
        continue;
      L.mkind = kind;
      L.mtext = t.substr(0, n);
      L.mg.clear();
      for (size_t i = 0; i < k; ++i)
        if (owner[i] >= 0) L.mg.push_back(owner[i]);
      L.mx = a.glyphs[(size_t)L.mg.front()].x;
      L.tx = first.x;
      if (kind == 2 && gap < 0.6 * L.size) L.mkind = -2;  // número sem recuo: confirmar abaixo
      continue;
    }
    // marcador desenhado (Chrome e outros): forma pequena à esquerda, na altura do x
    for (size_t k = 0; k < a.paths.size(); ++k) {
      auto& p = a.paths[k];
      if (p.clip || !(p.fill || p.stroke)) continue;
      double w = p.box.x1 - p.box.x0, h = p.box.y1 - p.box.y0, s = L.size;
      if (w > 0.6 * s || h > 0.6 * s || w < 0.1 * s || h < 0.1 * s) continue;
      double cy = (p.box.y0 + p.box.y1) / 2;
      if (cy < L.y || cy > L.y + 0.65 * s) continue;
      if (p.box.x1 > L.x0 - 0.1 * s || L.x0 - p.box.x1 > 2.5 * s) continue;
      L.mkind = 1;
      L.mtext = p.curves ? U"\u2022" : U"\u25AA";
      L.mpath = (int)k;
      L.mx = p.box.x0, L.tx = L.x0;
      break;
    }
  }
  // números sem recuo: só valem se outro item numerado começa no mesmo x,
  // ou se a linha seguinte continua no x do texto (recuo deslocado)
  for (size_t i = 0; i < a.lines.size(); ++i) {
    auto& L = a.lines[i];
    if (L.mkind != -2) continue;
    bool ok = false;
    for (size_t j = 0; j < a.lines.size() && !ok; ++j)
      if (j != i && std::abs(a.lines[j].mkind) == 2 && std::fabs(a.lines[j].mx - L.mx) < 1.0 &&
          std::fabs(a.lines[j].y - L.y) < 12 * L.size)
        ok = true;
    if (!ok && i + 1 < a.lines.size()) {
      auto& N = a.lines[i + 1];
      if (N.mkind == 0 && std::fabs(N.x0 - L.tx) < 0.3 * L.size && L.y - N.y > 0.8 * L.size && L.y - N.y < 1.8 * L.size)
        ok = true;
    }
    if (ok) {
      L.mkind = 2;
    } else {
      L.mkind = 0, L.mg.clear(), L.mtext.clear();
    }
  }
  for (auto& L : a.lines)
    for (int gi : L.mg) a.glyphs[(size_t)gi].marker = true;
}

void build_blocks(Analysis& a) {
  std::vector<Block>& out = a.blocks;
  auto start = [&](int li) {
    Block b;
    auto& L = a.lines[(size_t)li];
    b.lines.push_back(li);
    b.reason = L.reason;
    b.mark = L.mark;
    b.size = L.size;
    b.cell = L.cell;
    b.mkind = L.mkind;
    b.mtext = L.mtext;
    b.mx = L.mx, b.tx = L.tx;
    out.push_back(b);
  };
  for (size_t li = 0; li < a.lines.size(); ++li) {
    auto& L = a.lines[li];
    bool joined = false;
    if (!out.empty()) {
      Block& b = out.back();
      auto& P = a.lines[(size_t)b.lines.back()];
      if (L.cell != b.cell) {
        joined = false;
      } else if (L.mkind > 0 && L.mark < 0) {
        joined = false;  // cada item de lista é um parágrafo
      } else if (b.mkind > 0 && b.mark < 0) {
        // continuação do item: começa no x do texto (recuo deslocado)
        double s = std::max(L.size, P.size);
        double gap = P.y - L.y;
        double pitch = b.lines.size() >= 2 ? a.lines[(size_t)b.lines[b.lines.size() - 2]].y - P.y : gap;
        joined = !L.reason && std::fabs(L.x0 - b.tx) < 0.5 * s && std::fabs(L.size - b.size) < 0.12 * b.size &&
                 gap > 0.85 * s && gap < 1.75 * s && std::fabs(gap - pitch) < 0.15 * s;
      } else if (L.mark >= 0 || b.mark >= 0) {
        joined = L.mark == b.mark;
      } else if ((L.reason == nullptr) == (b.reason == nullptr) && !L.reason) {
        double s = std::max(L.size, P.size);
        double gap = P.y - L.y;
        bool size_ok = std::fabs(L.size - b.size) < 0.12 * b.size;
        bool gap_ok = gap > 0.85 * s && gap < 1.75 * s;
        if (gap_ok && b.lines.size() >= 2) {
          auto& P2 = a.lines[(size_t)b.lines[b.lines.size() - 2]];
          double pitch = P2.y - P.y;
          gap_ok = std::fabs(gap - pitch) < 0.15 * s;
        }
        double bx0 = 1e18, bx1 = -1e18;
        for (int k : b.lines) bx0 = std::min(bx0, a.lines[(size_t)k].x0), bx1 = std::max(bx1, a.lines[(size_t)k].x1);
        bool overlap = L.x0 < bx1 - 0.5 * s && L.x1 > bx0 + 0.5 * s;
        if (size_ok && gap_ok && overlap) {
          joined = true;
          // linha anterior curta: a primeira palavra desta caberia nela -> fim de parágrafo
          double room = bx1 - P.x1;
          double ww = word_width_first(a, L);
          bool centered = std::fabs((P.x0 + P.x1) / 2 - (L.x0 + L.x1) / 2) < 0.5 * s &&
                          std::fabs(P.x0 - L.x0) > 0.5 * s;
          if (!centered && ww > 0 && room > ww + 0.5 * s && b.lines.size() >= 1 && bx1 - bx0 > 8 * s) joined = false;
          // recuo de primeira linha no início do próximo parágrafo
          double left_ref = b.lines.size() >= 2 ? a.lines[(size_t)b.lines[1]].x0 : P.x0;
          if (!centered && L.x0 > left_ref + 0.8 * s && b.lines.size() >= 2) joined = false;
          // recuo do primeiro parágrafo: 1 linha recuada seguida de linha alinhada mais à esquerda
          if (joined && b.lines.size() == 1 && P.x0 > L.x0 + 0.8 * s) b.indent = P.x0 - L.x0;
        }
      }
    }
    if (joined)
      out.back().lines.push_back((int)li);
    else
      start((int)li);
  }
  for (auto& b : out) {
    std::vector<double> sizes, hss;
    b.box = R{};
    b.x0 = 1e18, b.x1 = -1e18;
    int min_op = INT32_MAX;
    for (size_t k = 0; k < b.lines.size(); ++k) {
      auto& L = a.lines[(size_t)b.lines[k]];
      if (L.reason && !b.reason) b.reason = L.reason;
      b.box.add(L.x0, L.y + L.desc);
      b.box.add(L.x1, L.y + L.asc);
      b.x0 = std::min(b.x0, k == 0 && b.indent > 0 ? L.x0 - b.indent : L.x0);
      b.x1 = std::max(b.x1, L.x1);
      for (int gi : L.g) {
        auto& g = a.glyphs[(size_t)gi];
        sizes.push_back(g.size);
        hss.push_back(g.hs);
        if (g.op < min_op) min_op = g.op, b.anchor = g.bt;
      }
      b.hard.push_back(false);
    }
    if (b.mkind > 0) b.x0 = b.tx;  // quebra de linha no x do texto; o marcador fica à esquerda
    b.size = median(sizes);
    b.hs = median(hss);
    b.first_base = a.lines[(size_t)b.lines[0]].y;
    if (b.lines.size() >= 2) {
      std::vector<double> gaps;
      for (size_t k = 1; k < b.lines.size(); ++k)
        gaps.push_back(a.lines[(size_t)b.lines[k - 1]].y - a.lines[(size_t)b.lines[k]].y);
      b.pitch = median(gaps);
    } else {
      b.pitch = 1.2 * b.size;
    }
    if (b.cell >= 0 && b.mark < 0) {
      // largura de quebra = interior da célula
      auto& c = a.cells[(size_t)b.cell];
      double pad = a.tables[(size_t)c.table].pad;
      b.x0 = std::min(b.x0, c.box.x0 + pad);
      b.x1 = std::max(b.x1, c.box.x1 - pad);
    }
    if (b.mark >= 0) {
      b.anchor = b.mark;
      QH d = a.marks[b.mark].dict;
      if (d.isDictionary()) {
        QH al = d.getKey("/Al");
        if (al.isName()) {
          std::string n = al.getName();
          b.align = n == "/C" ? AL_CENTER : n == "/R" ? AL_RIGHT : n == "/J" ? AL_JUSTIFY : AL_LEFT;
        }
        double lh = numv(d.getKey("/LH"), 0);
        if (lh > 0.5 && lh < 5) b.pitch = lh * b.size;
        b.indent = numv(d.getKey("/Ind"), 0);
        b.nat = numv(d.getKey("/Y0"), 0);
        QH bb = d.getKey("/BB");
        const Mark& mk = a.marks[b.mark];
        auto cx = a.ctx.find(b.mark);
        if (mk.tbw > 0 && cx != a.ctx.end()) {
          // caixa de texto: a largura vem da caixa (vale depois de mover ou redimensionar)
          const M& c = cx->second.ctm;
          if (std::fabs(c.b) < 1e-4 * std::fabs(c.a) && std::fabs(c.c) < 1e-4 * std::fabs(c.d) && std::fabs(c.a) > 1e-9) {
            double p0 = c.a * mk.tbpad + c.e, p1 = c.a * (mk.tbw - mk.tbpad) + c.e;
            b.x0 = std::min(p0, p1), b.x1 = std::max(p0, p1);
          }
          b.tbox = mk.tbid;
        } else if (bb.isArray() && bb.getArrayNItems() == 2) {
          b.x0 = numv(bb.getArrayItem(0), b.x0);
          b.x1 = numv(bb.getArrayItem(1), b.x1);
        }
        QH hb = d.getKey("/HB");
        if (hb.isArray())
          for (auto& h : hb.aitems()) {
            int k = (int)numv(h, -1);
            if (k >= 0 && k < (int)b.hard.size()) b.hard[(size_t)k] = true;
          }
      }
    } else {
      b.align = detect_align(a, b);
    }
  }
  // linha única: alinhamento pela posição entre as margens do texto da página
  double Lm = 1e18, Rm = -1e18;
  for (auto& b : out)
    if (!b.reason && b.mark < 0 && b.cell < 0) Lm = std::min(Lm, b.x0), Rm = std::max(Rm, b.x1);
  bool any_justify = false;
  for (auto& b : out) any_justify = any_justify || b.align == AL_JUSTIFY;
  for (auto& b : out) {
    // 2 linhas com a primeira terminando na margem direita, numa página justificada
    if (!b.reason && b.mark < 0 && b.lines.size() == 2 && b.align == AL_LEFT && any_justify &&
        std::fabs(a.lines[(size_t)b.lines[0]].x1 - Rm) < 0.3 * b.size)
      b.align = AL_JUSTIFY;
    if (b.reason || b.mark >= 0 || b.lines.size() != 1) continue;
    if (b.mkind > 0) {
      // item de lista de uma linha: à esquerda (justificado se a página é justificada e a linha vai até a margem)
      b.align = any_justify && std::fabs(b.x1 - Rm) < 0.3 * b.size ? AL_JUSTIFY : AL_LEFT;
      continue;
    }
    if (b.cell >= 0) {
      // célula: alinhamento pela posição dentro dela
      auto& L = a.lines[(size_t)b.lines[0]];
      double tol = std::max(1.5, 0.4 * b.size);
      double fl = L.x0 - b.x0, fr = b.x1 - L.x1;
      b.align = fl < tol ? AL_LEFT : fr < tol ? AL_RIGHT : std::fabs(fl - fr) < tol ? AL_CENTER : AL_LEFT;
      continue;
    }
    if (Rm <= Lm) continue;
    double tol = std::max(2.0, 0.6 * b.size);
    double c = (b.x0 + b.x1) / 2;
    if (std::fabs(b.x0 - Lm) < tol)
      b.align = AL_LEFT;
    else if (std::fabs(b.x1 - Rm) < tol)
      b.align = AL_RIGHT;
    else if (std::fabs(c - (Lm + Rm) / 2) < tol)
      b.align = AL_CENTER;
  }
  // sublinhados: retângulos finos logo abaixo da linha de base
  for (size_t ri = 0; ri < a.rects.size(); ++ri) {
    auto& r = a.rects[ri];
    if (a.rule_ops.count(r.paint_op)) continue;  // linha de tabela
    double h = r.box.y1 - r.box.y0;
    for (size_t bi = 0; bi < a.blocks.size(); ++bi) {
      auto& b = a.blocks[bi];
      if (b.reason) continue;
      bool used = false;
      for (int li : b.lines) {
        auto& L = a.lines[(size_t)li];
        double s = L.size;
        if (h < 0.015 * s || h > 0.13 * s) continue;
        if (r.box.y1 > L.y + 0.05 * s || r.box.y0 < L.y - 0.4 * s) continue;
        if (r.box.x1 < L.x0 - 0.5 * s || r.box.x0 > L.x1 + 0.5 * s) continue;
        // filete mais largo que a linha dos dois lados (rodapé, separador): não é sublinhado
        if (r.box.x0 < L.x0 - 0.3 * s && r.box.x1 > L.x1 + 0.3 * s) continue;
        for (int gi : L.g) {
          auto& g = a.glyphs[(size_t)gi];
          double cx = g.x + g.adv / 2;
          if (cx >= r.box.x0 && cx <= r.box.x1) b.underlined.insert(gi), used = true;
        }
      }
      if (used) {
        b.rects.push_back((int)ri);
        break;
      }
    }
  }
}

// Links: cada glifo dentro da área de um /Link pertence a ele; o link pertence
// ao parágrafo com a maioria dos seus glifos.
void attach_links(Analysis& a) {
  std::vector<int> owner(a.glyphs.size(), -1);
  for (size_t bi = 0; bi < a.blocks.size(); ++bi)
    if (a.blocks[bi].frame < 0)
    for (int li : a.blocks[bi].lines)
      for (int gi : a.lines[(size_t)li].g) owner[(size_t)gi] = (int)bi;
  for (size_t k = 0; k < a.annots.size(); ++k) {
    auto& an = a.annots[k];
    if (an.subtype != "Link") continue;
    std::map<int, int> votes;
    for (size_t gi = 0; gi < a.glyphs.size(); ++gi) {
      auto& g = a.glyphs[gi];
      if (g.link >= 0 || g.dup) continue;
      double cx = g.x + g.adv / 2, cy = g.y + (g.asc + g.desc) / 2;
      bool in = false;
      if (!an.quads.empty()) {
        for (auto& q : an.quads)
          if (cx >= q.x0 - 0.5 && cx <= q.x1 + 0.5 && cy >= q.y0 - 0.5 && cy <= q.y1 + 0.5) in = true;
      } else {
        in = cx >= an.rect.x0 - 0.5 && cx <= an.rect.x1 + 0.5 && cy >= an.rect.y0 - 0.5 && cy <= an.rect.y1 + 0.5;
      }
      if (!in) continue;
      g.link = (int)k;
      if (owner[gi] >= 0) votes[owner[gi]]++;
    }
    int best = -1, bv = 0;
    for (auto& [b, v] : votes)
      if (v > bv) best = b, bv = v;
    an.block = best;
  }
}

// ------------------------------------------------------------------ mapa para a tela

struct Disp {
  R crop;
  int rot = 0;
  double W() const { return (rot % 180 == 0) ? crop.x1 - crop.x0 : crop.y1 - crop.y0; }
  double H() const { return (rot % 180 == 0) ? crop.y1 - crop.y0 : crop.x1 - crop.x0; }
  void map(double x, double y, double& u, double& v) const {
    double w = crop.x1 - crop.x0, h = crop.y1 - crop.y0;
    switch (rot) {
      case 90: u = (y - crop.y0) / h, v = (x - crop.x0) / w; break;
      case 180: u = (crop.x1 - x) / w, v = (y - crop.y0) / h; break;
      case 270: u = (crop.y1 - y) / h, v = (crop.x1 - x) / w; break;
      default: u = (x - crop.x0) / w, v = (crop.y1 - y) / h;
    }
  }
  std::string rect(const R& r) const {
    double u0, v0, u1, v1;
    map(r.x0, r.y0, u0, v0);
    map(r.x1, r.y1, u1, v1);
    char b[128];
    std::snprintf(b, sizeof b, "%.5f\t%.5f\t%.5f\t%.5f", std::min(u0, u1), std::min(v0, v1), std::max(u0, u1),
                  std::max(v0, v1));
    return b;
  }
};

R page_box(QH page, const char* key) {
  QH b = page.getKey(key);
  R r;
  if (b.isArray() && b.getArrayNItems() == 4) {
    r.add(numv(b.getArrayItem(0)), numv(b.getArrayItem(1)));
    r.add(numv(b.getArrayItem(2)), numv(b.getArrayItem(3)));
  }
  return r;
}

Disp disp_of(QH page) {
  Disp d;
  R media = page_box(page, "/MediaBox");
  if (media.empty()) media = R{0, 0, 612, 792};
  R crop = page_box(page, "/CropBox");
  d.crop = crop.empty() ? media : inter(crop, media);
  if (d.crop.empty()) d.crop = media;
  int r = (int)numv(page.getKey("/Rotate"), 0);
  r = ((r % 360) + 360) % 360;
  d.rot = (r / 90) * 90;
  return d;
}

std::string esc(const std::string& s) {
  std::string o;
  for (char c : s) {
    if (c == '\t')
      o += "\\t";
    else if (c == '\n')
      o += "\\n";
    else if (c == '\\')
      o += "\\\\";
    else if (c == '\r')
      continue;
    else
      o += c;
  }
  return o;
}

std::string unesc(const std::string& s) {
  std::string o;
  for (size_t i = 0; i < s.size(); ++i) {
    if (s[i] == '\\' && i + 1 < s.size()) {
      char n = s[++i];
      o += n == 't' ? '\t' : n == 'n' ? '\n' : n;
    } else {
      o += s[i];
    }
  }
  return o;
}

std::vector<std::string> split_tabs(const std::string& line) {
  std::vector<std::string> f;
  size_t s = 0;
  for (;;) {
    size_t e = line.find('\t', s);
    f.push_back(line.substr(s, e == std::string::npos ? std::string::npos : e - s));
    if (e == std::string::npos) break;
    s = e + 1;
  }
  return f;
}

// ------------------------------------------------------------------ sessão: análise

int page_index_of(Session& s, QH pg) {
  if (!pg.isIndirect()) return -1;
  for (size_t i = 0; i < s.pages.size(); ++i)
    if (s.pages[i].getObjGen() == pg.getObjGen()) return (int)i;
  return -1;
}

// Destino de um link como texto ("U:url", "P:2", "N:nome", "X").
std::string link_target(Session& s, QH an) {
  QH a = an.getKey("/A");
  QH dest = an.getKey("/Dest");
  if (a.isDictionary()) {
    QH st = a.getKey("/S");
    std::string sn = st.isName() ? st.getName() : "";
    if (sn == "/URI" && a.getKey("/URI").isString()) return "U:" + a.getKey("/URI").getUTF8Value();
    if (sn == "/GoTo") dest = a.getKey("/D");
    else return "X";
  }
  if (dest.isArray() && dest.getArrayNItems() > 0) {
    QH pg = dest.getArrayItem(0);
    if (pg.isInteger()) return "P:" + std::to_string(pg.getIntValue());
    int k = page_index_of(s, pg);
    if (k >= 0) return "P:" + std::to_string(k);
  }
  if (dest.isName()) return "N:" + dest.getName().substr(1);
  if (dest.isString()) return "N:" + dest.getUTF8Value();
  return "X";
}

void read_annots(Session& s, QH pg, Analysis& a) {
  QH arr = pg.getKey("/Annots");
  if (!arr.isArray()) return;
  int n = arr.getArrayNItems();
  for (int i = 0; i < n; ++i) {
    QH an = arr.getArrayItem(i);
    if (!an.isDictionary()) continue;
    AnnotRec r;
    r.idx = i;
    r.obj = an;
    QH st = an.getKey("/Subtype");
    r.subtype = st.isName() ? st.getName().substr(1) : "";
    QH rc = an.getKey("/Rect");
    if (!rc.isArray() || rc.getArrayNItems() != 4) continue;
    double x0 = numv(rc.getArrayItem(0)), y0 = numv(rc.getArrayItem(1)), x1 = numv(rc.getArrayItem(2)),
           y1 = numv(rc.getArrayItem(3));
    r.rect.add(x0, y0);
    r.rect.add(x1, y1);
    QH qp = an.getKey("/QuadPoints");
    if (qp.isArray() && qp.getArrayNItems() % 8 == 0)
      for (int k = 0; k + 8 <= qp.getArrayNItems(); k += 8) {
        R q;
        for (int j = 0; j < 8; j += 2) q.add(numv(qp.getArrayItem(k + j)), numv(qp.getArrayItem(k + j + 1)));
        r.quads.push_back(q);
      }
    if (r.subtype == "Link") r.target = link_target(s, an);
    a.annots.push_back(std::move(r));
  }
}

// Texto girado: para cada ângulo, analisa de novo a página num quadro girado
// (o texto fica horizontal) e junta os parágrafos editáveis à análise.
// Junta à análise os parágrafos editáveis de uma análise auxiliar (quadro girado
// ou formulário). Devolve se juntou algum.
bool merge_sub(Analysis& a, Analysis& fa, const M& F, int form) {
  int fi = (int)a.frames.size();
  a.frames.push_back(F);
  a.fctx.push_back(fa.ctx);
  a.fform.push_back(form);
  int go = (int)a.glyphs.size(), lo = (int)a.lines.size();
  bool any = false;
  // fontes e cores da análise auxiliar
  std::vector<int> fmap(fa.fonts.size()), cmap(fa.colors.size());
  for (size_t i = 0; i < fa.fonts.size(); ++i) {
    if (form < 0 && a.font_by_res.count(fa.fonts[i].res)) {
      fmap[i] = a.font_by_res[fa.fonts[i].res];
      continue;
    }
    PFont f = fa.fonts[i];
    f.key = "/@" + std::to_string(fi) + f.res;
    fmap[i] = (int)a.fonts.size();
    a.font_by_res[f.key] = fmap[i];
    a.fonts.push_back(f);
  }
  for (size_t i = 0; i < fa.colors.size(); ++i) {
    auto it = a.color_idx.find(fa.colors[i]);
    if (it != a.color_idx.end()) {
      cmap[i] = it->second;
    } else {
      cmap[i] = (int)a.colors.size();
      a.color_idx[fa.colors[i]] = cmap[i];
      a.colors.push_back(fa.colors[i]);
    }
  }
  for (auto g : fa.glyphs) {
    if (g.font >= 0) g.font = fmap[(size_t)g.font];
    g.color = cmap[(size_t)g.color];
    a.glyphs.push_back(g);
  }
  for (auto& L : fa.lines) {
    Line n = L;
    for (auto& x : n.g) x += go;
    for (auto& x : n.mg) x += go;
    n.mpath = -1;
    n.frame = fi;
    a.lines.push_back(n);
  }
  for (auto& b : fa.blocks) {
    if (b.reason) continue;
    Block n = b;
    for (auto& x : n.lines) x += lo;
    std::set<int> ul;
    for (int x : b.underlined) ul.insert(x + go);
    n.underlined = ul;
    n.rects.clear();
    n.frame = fi;
    n.cell = -1;
    a.blocks.push_back(n);
    any = true;
  }
  for (auto& [k, m] : fa.marks)
    if (form < 0 && !a.marks.count(k)) a.marks[k] = m;
  return any;
}

// Texto girado: para cada ângulo, analisa de novo a página num quadro girado
// (o texto fica horizontal) e junta os parágrafos editáveis à análise.
void add_frames(Session& s, QH pg, Analysis& a) {
  std::vector<double> angs;
  for (auto& g : a.glyphs) {
    if (!g.reason || std::strcmp(g.reason, "girado") != 0) continue;
    bool seen = false;
    for (double t : angs) seen = seen || std::fabs(std::remainder(t - g.ang, (2 * 3.14159265358979323846))) < 2e-3;
    if (!seen && angs.size() < 6) angs.push_back(g.ang);
  }
  for (double t : angs) {
    double c = std::cos(t), sn = std::sin(t);
    M F{c, -sn, sn, c, 0, 0};  // gira -t
    Analysis fa;
    fa.crop = transform(a.crop, F);
    Walker w(s, pg, fa, nullptr);
    w.set_frame(F);
    QPDFPageObjectHelper(pg).parseContents(&w);
    build_lines(fa);
    detect_lists(fa);
    build_blocks(fa);
    if (!merge_sub(a, fa, F, -1)) continue;
    // some os pedaços "girado" deste ângulo da análise normal
    std::vector<Block> keep;
    for (auto& b : a.blocks) {
      bool drop = b.frame < 0 && b.reason && std::strcmp(b.reason, "girado") == 0;
      if (drop)
        for (int li : b.lines)
          for (int gi : a.lines[(size_t)li].g)
            if (std::fabs(std::remainder(a.glyphs[(size_t)gi].ang - t, (2 * 3.14159265358979323846))) >= 2e-3) drop = false;
      if (!drop) keep.push_back(b);
    }
    a.blocks.swap(keep);
  }
}

// Onde ler os recursos de um formulário (os dele ou, se não tiver, os da página).
QH form_holder(QH pg, QH x) {
  QH d = x.getDict();
  return d.getKey("/Resources").isDictionary() ? d : pg;
}

// Texto dentro de formulários (XObject) desenhados na página.
void add_forms(Session& s, QH pg, Analysis& a) {
  std::set<QPDFObjGen> done;
  for (size_t k = 0; k < a.form_uses.size() && k < 32; ++k) {
    auto& fu = a.form_uses[k];
    if (fu.x.isIndirect() && !done.insert(fu.x.getObjGen()).second) continue;  // desenhado 2 vezes: só o 1º
    Analysis fa;
    fa.crop = a.crop;
    try {
      Walker w(s, form_holder(pg, fu.x), fa, nullptr);
      w.set_frame(fu.ctm);
      fu.x.parseAsContents(&w);
    } catch (std::exception&) {
      continue;
    }
    build_lines(fa);
    detect_lists(fa);
    build_blocks(fa);
    merge_sub(a, fa, M{}, (int)k);
  }
}

std::shared_ptr<Analysis> analyze(Session& s, int page) {
  auto it = s.cache.find(page);
  if (it != s.cache.end()) return it->second;
  auto a = std::make_shared<Analysis>();
  QH pg = s.pages[(size_t)page];
  Disp d = disp_of(pg);
  a->crop = d.crop;
  a->rotate = d.rot;
  try {
    Walker w(s, pg, *a, nullptr);
    QPDFPageObjectHelper(pg).parseContents(&w);
    read_annots(s, pg, *a);
    detect_tables(*a);
    build_lines(*a);
    detect_lists(*a);
    build_blocks(*a);
    add_frames(s, pg, *a);
    add_forms(s, pg, *a);
    attach_links(*a);
  } catch (std::exception& e) {
    a->error = e.what();
    a->glyphs.clear();
    a->lines.clear();
    a->blocks.clear();
  }
  s.cache[page] = a;
  return a;
}

struct RunOut {
  int font, color;
  double size;
  bool underline;
  std::u32string text;
  int link = -1;
};

// Texto do parágrafo em trechos de mesma formatação.
std::vector<RunOut> block_runs(const Analysis& a, const Block& b) {
  std::vector<RunOut> runs;
  auto add = [&](int font, int color, double size, bool ul, const std::u32string& t, int link) {
    if (t.empty()) return;
    if (!runs.empty()) {
      auto& r = runs.back();
      if (r.font == font && r.color == color && std::fabs(r.size - size) < 0.05 && r.underline == ul && r.link == link) {
        r.text += t;
        return;
      }
    }
    runs.push_back({font, color, size, ul, t, link});
  };
  for (size_t k = 0; k < b.lines.size(); ++k) {
    auto& L = a.lines[(size_t)b.lines[k]];
    std::vector<int> owner;
    std::u32string t = line_text(a, L, &owner);
    for (size_t i = 0; i < t.size(); ++i) {
      int gi = owner[i];
      if (gi < 0) {
        // espaço sintético: formatação do anterior
        if (!runs.empty()) runs.back().text += t[i];
        continue;
      }
      auto& g = a.glyphs[(size_t)gi];
      add(g.font, g.color, std::round(g.size * 100) / 100, b.underlined.count(gi) > 0, std::u32string(1, t[i]), g.link);
    }
    if (k + 1 < b.lines.size() && !runs.empty()) {
      char32_t last = runs.back().text.empty() ? 0 : runs.back().text.back();
      std::u32string nt = line_text(a, a.lines[(size_t)b.lines[k + 1]], nullptr);
      bool cjk = is_cjk(last) || (!nt.empty() && is_cjk(nt[0]));
      if (b.hard[k])
        runs.back().text += U'\n';
      else if (last != U'-' && last != 0xAD && last != U'/' && !cjk)
        runs.back().text += U' ';
    }
  }
  return runs;
}

// Texto original do parágrafo (como em block_runs) e onde cada linha
// automática (não manual) terminava: índice do 1º caractere da linha seguinte.
std::u32string block_text_breaks(const Analysis& a, const Block& b, std::vector<int>& breaks, std::vector<int>* starts = nullptr) {
  std::u32string all;
  for (size_t k = 0; k < b.lines.size(); ++k) {
    auto& L = a.lines[(size_t)b.lines[k]];
    if (starts) starts->push_back((int)all.size());
    std::vector<int> owner;
    all += line_text(a, L, &owner);
    if (k + 1 < b.lines.size()) {
      char32_t last = all.empty() ? 0 : all.back();
      std::u32string nt = line_text(a, a.lines[(size_t)b.lines[k + 1]], nullptr);
      bool cjk = is_cjk(last) || (!nt.empty() && is_cjk(nt[0]));
      if (b.hard[k]) {
        all += U'\n';
      } else {
        if (last != U'-' && last != 0xAD && last != U'/' && !cjk) all += U' ';
        breaks.push_back((int)all.size());
      }
    }
  }
  return all;
}

// ------------------------------------------------------------------ especificação e diagramação

struct SpecRun {
  std::string family;
  bool bold = false, italic = false, underline = false;
  double size = 12;
  uint32_t rgb = 0;
  std::string srcfont;  // "F1" (sem barra) ou vazio
  std::u32string text;
  std::string link;     // "" | "a3" (link existente) | "U:url" | "P:página"
};

struct Spec {
  int align = AL_LEFT;
  double lh = 1.2;
  double indent = 0;
  bool rewrap = false;  // ignora as quebras originais (a largura disponível mudou)
  int wrap = 0;         // 0: decide sozinho; 1: linhas por trechos livres (desvia de objetos); -1: não desvia
  std::vector<SpecRun> runs;
};

bool parse_spec(const std::string& text, Spec& sp, std::string& err) {
  size_t s = 0;
  while (s < text.size()) {
    size_t e = text.find('\n', s);
    std::string line = text.substr(s, e == std::string::npos ? std::string::npos : e - s);
    s = e == std::string::npos ? text.size() : e + 1;
    if (line.empty()) continue;
    auto f = split_tabs(line);
    if (f[0] == "A" && f.size() >= 4) {
      std::string al = f[1];
      sp.align = al == "center" ? AL_CENTER : al == "right" ? AL_RIGHT : al == "justify" ? AL_JUSTIFY : AL_LEFT;
      sp.lh = std::clamp(std::atof(f[2].c_str()), 0.6, 4.0);
      sp.indent = std::max(0.0, std::atof(f[3].c_str()));
      sp.rewrap = f.size() >= 5 && f[4] == "1";
    } else if (f[0] == "R" && f.size() >= 9) {
      SpecRun r;
      r.family = unesc(f[1]);
      r.bold = f[2] == "1";
      r.italic = f[3] == "1";
      r.underline = f[4] == "1";
      r.size = std::clamp(std::atof(f[5].c_str()), 1.0, 400.0);
      r.rgb = (uint32_t)std::strtoul(f[6].c_str(), nullptr, 16);
      r.srcfont = f[7] == "-" ? "" : f[7];
      r.text = utf32(unesc(f[8]));
      if (f.size() >= 10 && f[9] != "-") r.link = unesc(f[9]);
      sp.runs.push_back(r);
    }
  }
  if (sp.runs.empty()) {
    err = "Especificação vazia.";
    return false;
  }
  return true;
}

struct GOut {
  std::string font;  // nome do recurso
  double size = 0, hs = 1;
  std::string color;
  std::string bytes;
  double x = 0, y = 0, natural = 0;
  int vis = 0;  // ordem visual na linha (bidi); desempata glifos na mesma posição
  std::u32string actual;  // texto real quando o ToUnicode da fonte diz outra coisa
};

// Escreve glifos já posicionados: um BT por bloco contínuo de mesma fonte.
std::string write_glyphs(const std::vector<GOut>& gs) {
  std::string out;
  size_t i = 0;
  if (gs.empty()) return out;
  out += "BT\n0 Tc 0 Tw 0 Ts 0 Tr\n";
  std::string cur_font, cur_color;
  double cur_size = -1, cur_hs = -1;
  while (i < gs.size()) {
    const GOut& g0 = gs[i];
    size_t j = i;
    while (j < gs.size() && gs[j].font == g0.font && std::fabs(gs[j].size - g0.size) < 1e-6 &&
           std::fabs(gs[j].hs - g0.hs) < 1e-6 && gs[j].color == g0.color && std::fabs(gs[j].y - g0.y) < 1e-6)
      ++j;
    if (g0.font != cur_font || std::fabs(g0.size - cur_size) > 1e-6) {
      out += g0.font + " " + num(g0.size) + " Tf\n";
      cur_font = g0.font;
      cur_size = g0.size;
    }
    if (std::fabs(g0.hs - cur_hs) > 1e-6) {
      out += num(g0.hs * 100) + " Tz\n";
      cur_hs = g0.hs;
    }
    if (g0.color != cur_color) {
      out += g0.color + "\n";
      cur_color = g0.color;
    }
    out += "1 0 0 1 " + num(g0.x) + " " + num(g0.y) + " Tm\n[";
    double pen = g0.x;
    double k = 1000.0 / (g0.size * g0.hs);
    std::string run;
    for (size_t t = i; t < j; ++t) {
      const GOut& g = gs[t];
      double n = -(g.x - pen) * k;
      if (std::fabs(n) > 0.05) {
        if (!run.empty()) out += hex_str(run), run.clear();
        out += " " + num(n) + " ";
      }
      if (!g.actual.empty()) {
        // fora do TJ, num Span com /ActualText: a extração lê o texto certo
        if (!run.empty()) out += hex_str(run), run.clear();
        out += "] TJ\n/Span <</ActualText <FEFF" + hex_bytes(utf16be_encode(g.actual)).substr(1);
        out.pop_back();
        out += ">>> BDC\n[" + hex_str(g.bytes) + "] TJ\nEMC\n[";
      } else
        run += g.bytes;
      pen = g.x + g.natural;
    }
    if (!run.empty()) out += hex_str(run);
    out += "] TJ\n";
    i = j;
  }
  out += "ET\n";
  return out;
}

std::string rect_op(const R& r) {
  return num(r.x0) + " " + num(r.y0) + " " + num(r.x1 - r.x0) + " " + num(r.y1 - r.y0) + " re f\n";
}

// Envolve conteúdo em marcação + CTM desfeita.
std::string wrap(const std::string& body, const Ctx& c, bool use_ctx, const std::string& dict) {
  std::string s = "/FiLume " + dict + " BDC\nq\n";
  if (use_ctx && !c.ctm.identity()) {
    M inv;
    c.ctm.invert(inv);
    s += num(inv.a) + " " + num(inv.b) + " " + num(inv.c) + " " + num(inv.d) + " " + num(inv.e) + " " + num(inv.f) +
         " cm\n";
  }
  return s + body + "Q\nEMC\n";
}

struct Ch {
  char32_t u;
  int run;
  bool hard = false;
  int pf = -1;            // fonte do PDF reaproveitada
  NewFont* nf = nullptr;  // fonte nova
  double adv = 0;         // avanço (pt), sem justificação
  double asc = 0, desc = 0;
  struct Gl {
    std::string bytes;
    double natural = 0, dx = 0;
    std::u32string actual;
  };
  std::vector<Gl> gl;
  double x = 0;  // posição final
  int line = 0;
  int vis = 0;  // ordem visual na linha
};

struct LayLine {
  int from = 0, to = 0;  // [from, to)
  double width = 0, asc = 0, desc = 0, size = 0;
  bool hard = false;
  int spaces = 0;
  double y = 0, x = 0, extra = 0;
  int orig = -1;  // linha original idêntica (índice em Block::lines): reemite os glifos originais
};

NewFont* new_font(Session& s, const FaceInfo* face, std::string& err) {
  auto it = s.by_face.find(face);
  if (it != s.by_face.end()) return it->second;
  auto sh = load_shaper(*face);
  if (!sh) {
    err = "Não foi possível carregar a fonte " + face->family + " (" + fl::file_name_of(face->path) + ").";
    return nullptr;
  }
  auto nf = std::make_unique<NewFont>();
  nf->face = face;
  nf->sh = sh;
  int k = (int)s.nfonts.size() + 1;
  std::string ps = shaper_psname(*sh);
  if (ps.empty()) ps = face->psname.empty() ? face->family + "-" + face->style : face->psname;
  std::string clean;
  for (char c : ps)
    if (c > 32 && c < 127 && !strchr("()<>[]{}/%#", c)) clean += c;
  if (clean.empty()) clean = "FiLumeFont";
  // prefixo de subconjunto único (o mesmo nome em dois subconjuntos confunde leitores)
  static std::mt19937_64 rng{std::random_device{}() ^ (uint64_t)std::chrono::steady_clock::now().time_since_epoch().count()};
  std::string tag;
  for (int i = 0; i < 6; ++i) tag += (char)('A' + rng() % 26);
  (void)k;
  nf->ps = tag + "+" + clean;
  double lg;
  shaper_metrics(*sh, nf->asc, nf->desc_m, lg, nf->ul_pos, nf->ul_th);
  if (nf->asc <= 0) nf->asc = 800;
  if (nf->desc_m >= 0) nf->desc_m = -200;
  NewFont* p = nf.get();
  s.nfonts.push_back(std::move(nf));
  s.by_face[face] = p;
  return p;
}

std::string tounicode_cmap(const std::map<uint32_t, std::u32string>& m) {
  std::string s =
      "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n"
      "/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n"
      "/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n"
      "1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n";
  std::vector<std::pair<uint32_t, std::u32string>> v(m.begin(), m.end());
  for (size_t i = 0; i < v.size(); i += 100) {
    size_t n = std::min<size_t>(100, v.size() - i);
    s += std::to_string(n) + " beginbfchar\n";
    for (size_t k = i; k < i + n; ++k) {
      char b[8];
      std::snprintf(b, sizeof b, "%04X", v[k].first & 0xFFFF);
      std::string dst;
      for (char32_t c : v[k].second) {
        char h[16];
        if (c >= 0x10000) {
          uint32_t x = c - 0x10000;
          std::snprintf(h, sizeof h, "%04X%04X", 0xD800 + (x >> 10), 0xDC00 + (x & 0x3FF));
        } else {
          std::snprintf(h, sizeof h, "%04X", (unsigned)c);
        }
        dst += h;
      }
      if (dst.empty()) dst = "FFFD";
      s += "<" + std::string(b) + "> <" + dst + ">\n";
    }
    s += "endbfchar\n";
  }
  s += "endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n";
  return s;
}

void refresh_font(Session& s, NewFont& f) {
  if (!f.dirty && f.type0) return;
  QPDF& q = s.q;
  if (!f.type0) {
    f.file = q.newStream();
    f.tounicode = q.newStream();
    QH fd = QH::newDictionary();
    fd.replaceKey("/Type", QH::newName("/FontDescriptor"));
    fd.replaceKey("/FontName", QH::newName("/" + f.ps));
    int flags = 32;
    if (f.face->italic) flags |= 64;
    fd.replaceKey("/Flags", QH::newInteger(flags));
    fd.replaceKey("/FontBBox", QH::parse("[-1000 " + num(f.desc_m) + " 2000 " + num(f.asc) + "]"));
    fd.replaceKey("/ItalicAngle", QH::newInteger(f.face->italic ? -12 : 0));
    fd.replaceKey("/Ascent", QH::newReal(f.asc, 1));
    fd.replaceKey("/Descent", QH::newReal(f.desc_m, 1));
    fd.replaceKey("/CapHeight", QH::newReal(f.asc * 0.86, 1));
    fd.replaceKey("/StemV", QH::newInteger(f.face->bold ? 140 : 80));
    fd.replaceKey(f.face->cff ? "/FontFile3" : "/FontFile2", f.file);
    f.desc = q.makeIndirectObject(fd);
    QH cid = QH::newDictionary();
    cid.replaceKey("/Type", QH::newName("/Font"));
    cid.replaceKey("/Subtype", QH::newName(f.face->cff ? "/CIDFontType0" : "/CIDFontType2"));
    cid.replaceKey("/BaseFont", QH::newName("/" + f.ps));
    cid.replaceKey("/CIDSystemInfo", QH::parse("<< /Registry (Adobe) /Ordering (Identity) /Supplement 0 >>"));
    cid.replaceKey("/FontDescriptor", f.desc);
    cid.replaceKey("/DW", QH::newInteger(1000));
    if (!f.face->cff) cid.replaceKey("/CIDToGIDMap", QH::newName("/Identity"));
    f.cid = q.makeIndirectObject(cid);
    QH t0 = QH::newDictionary();
    t0.replaceKey("/Type", QH::newName("/Font"));
    t0.replaceKey("/Subtype", QH::newName("/Type0"));
    t0.replaceKey("/BaseFont", QH::newName("/" + f.ps));
    t0.replaceKey("/Encoding", QH::newName("/Identity-H"));
    QH arr = QH::newArray();
    arr.appendItem(f.cid);
    t0.replaceKey("/DescendantFonts", arr);
    t0.replaceKey("/ToUnicode", f.tounicode);
    f.type0 = q.makeIndirectObject(t0);
  }
  // larguras
  std::string w = "[";
  for (uint32_t g : f.gids) w += std::to_string(g) + " [" + num(shaper_width(*f.sh, g)) + "] ";
  w += "]";
  f.cid.replaceKey("/W", QH::parse(w));
  f.tounicode.replaceStreamData(tounicode_cmap(f.uni), QH::newNull(), QH::newNull());
  std::string data = subset_font(*f.sh, f.gids);
  if (data.empty()) data = full_font_bytes(*f.sh);
  if (f.face->cff) {
    f.file.replaceStreamData(data, QH::newNull(), QH::newNull());
    f.file.getDict().replaceKey("/Subtype", QH::newName("/OpenType"));
  } else {
    f.file.replaceStreamData(data, QH::newNull(), QH::newNull());
    f.file.getDict().replaceKey("/Length1", QH::newInteger((long long)data.size()));
  }
  f.dirty = false;
}

void refresh_all(Session& s) {
  for (auto& f : s.nfonts)
    if (f->dirty || !f->type0) refresh_font(s, *f);
}

std::vector<const FaceInfo*> fallback_faces(bool serif, bool bold, bool italic) {
  std::vector<const FaceInfo*> v;
  const char* fams[] = {"Arial", "Liberation Sans", "DejaVu Sans", "Noto Sans", "Segoe UI", "Times New Roman",
                        "Liberation Serif", "DejaVu Serif", "Segoe UI Symbol", "Noto Sans Symbols", "Cambria Math",
                        "DejaVu Sans Mono",
                        // outras escritas: as do Windows primeiro, depois as Noto (Linux)
                        "Microsoft YaHei", "SimSun", "Yu Gothic", "Meiryo", "MS Gothic", "Malgun Gothic",
                        "Noto Sans CJK SC", "Noto Sans CJK JP", "Noto Serif CJK JP", "Tahoma", "Noto Naskh Arabic",
                        "Noto Sans Arabic", "Noto Sans Hebrew", "David", "Nirmala UI", "Leelawadee UI"};
  if (serif) std::swap(fams[0], fams[5]);
  for (const char* f : fams) {
    bool sub = false;
    const FaceInfo* fi = find_face(f, bold, italic, serif, &sub);
    if (fi && !sub && std::find(v.begin(), v.end(), fi) == v.end()) v.push_back(fi);
  }
  for (auto& f : font_index())
    if (f.embeddable && v.size() < 40 && std::find(v.begin(), v.end(), &f) == v.end()) v.push_back(&f);
  return v;
}

std::string norm_family(const std::string& s) {
  std::string o;
  for (char c : s)
    if (std::isalnum((unsigned char)c)) o += (char)std::tolower((unsigned char)c);
  return o;
}

struct Layout {
  double nat = 0;  // posição natural da 1ª linha quando um objeto a empurrou para baixo
  std::vector<Ch> chars;
  std::vector<LayLine> lines;
  std::string content;  // conteúdo novo (sem marcação)
  R box;
  std::vector<std::string> warnings;
  std::set<NewFont*> used;
  std::set<int> reused;
};

// Nome do recurso da fonte nova nesta página (livre no /Font da página).
std::string res_name(Session& s, NewFont* nf, int page) {
  auto it = nf->res.find(page);
  if (it != nf->res.end()) return it->second;
  QH res = s.pages[(size_t)page].getKey("/Resources");
  QH fonts = res.isDictionary() ? res.getKey("/Font") : QH();
  std::set<std::string> taken;
  for (auto& f : s.nfonts) {
    auto r = f->res.find(page);
    if (r != f->res.end()) taken.insert(r->second);
  }
  for (;;) {
    std::string n = "/FlEd" + std::to_string(++s.counter);
    if (taken.count(n)) continue;
    if (fonts.isDictionary() && fonts.hasKey(n)) continue;
    nf->res[page] = n;
    return n;
  }
}

void wrap_obstacles(Session& s, int page, std::vector<WrapObs>& out);  // edit_obj.inl

// Faixa horizontal que cada objeto ocupa na altura [y0, y1] (com a distância).
std::vector<std::pair<double, double>> wrap_blocked(const std::vector<WrapObs>& ws, long long self, double xl, double xr, double y0,
                                                    double y1, bool* full) {
  std::vector<std::pair<double, double>> blk;
  if (full) *full = false;
  for (auto& w : ws) {
    if (w.id == self) continue;
    double vd = w.mode == 3 ? w.dist : w.dist * 0.5;
    if (w.box.y1 + vd < y0 || w.box.y0 - vd > y1) continue;
    if (w.box.x1 + w.dist < xl || w.box.x0 - w.dist > xr) continue;
    if (w.mode == 3) {
      if (full) *full = true;
      blk.push_back({xl - 1, xr + 1});
      continue;
    }
    double a = w.box.x0, b = w.box.x1;
    if (w.mode == 2 && w.poly.size() >= 3) {
      a = 1e18, b = -1e18;
      double ya = y0 - vd, yb = y1 + vd;
      size_t n = w.poly.size();
      for (size_t i = 0; i < n; ++i) {
        auto p = w.poly[i], q = w.poly[(i + 1) % n];
        if (p.second >= ya && p.second <= yb) a = std::min(a, p.first), b = std::max(b, p.first);
        for (double yy : {ya, yb})
          if ((p.second - yy) * (q.second - yy) < 0) {
            double x = p.first + (yy - p.second) * (q.first - p.first) / (q.second - p.second);
            a = std::min(a, x), b = std::max(b, x);
          }
      }
      if (a > b) continue;
    }
    blk.push_back({a - w.dist, b + w.dist});
  }
  return blk;
}

// Trechos livres de [xl, xr] na altura [y0, y1], com pelo menos minw de largura.
std::vector<std::pair<double, double>> wrap_free(const std::vector<WrapObs>& ws, long long self, double xl, double xr, double y0,
                                                 double y1, double minw) {
  auto blk = wrap_blocked(ws, self, xl, xr, y0, y1, nullptr);
  std::sort(blk.begin(), blk.end());
  std::vector<std::pair<double, double>> out;
  double x = xl;
  for (auto& [a, b] : blk) {
    if (a > x && std::min(a, xr) - x >= minw) out.push_back({x, std::min(a, xr)});
    x = std::max(x, b);
    if (x >= xr) break;
  }
  if (xr - x >= minw) out.push_back({x, xr});
  return out;
}

bool do_layout(Session& s, Analysis& a, int page, const Block& b, const Spec& sp, Layout& L, std::string& err) {
  // objetos com disposição do texto: 1ª passada normal; se alguma linha
  // encostar num deles, refaz com as linhas nos trechos livres
  if (sp.wrap == 0 && b.frame < 0 && b.cell < 0 && b.tbox < 0) {
    if (!a.wraps_ready) {
      a.wraps_ready = true;
      try {
        wrap_obstacles(s, page, a.wraps);
      } catch (std::exception&) {
        a.wraps.clear();
      }
    }
    Spec s0 = sp;
    s0.wrap = -1;
    if (a.wraps.empty() && b.nat <= b.first_base + 0.5) return do_layout(s, a, page, b, s0, L, err);
    if (!do_layout(s, a, page, b, s0, L, err)) return false;
    bool hit = false;
    for (auto& l : L.lines) {
      double x1 = l.x + std::max(l.width + l.extra * l.spaces, 0.1);
      for (auto& [p, q] : wrap_blocked(a.wraps, b.tbox, l.x, x1, l.y + l.desc, l.y + l.asc, nullptr))
        if (q > l.x && p < x1) hit = true;
    }
    // o parágrafo já desviava (linhas encurtadas ao lado do objeto) ou foi
    // empurrado por um objeto: refaz também
    if (!hit && !sp.rewrap && b.nat <= b.first_base + 0.5) return true;
    Spec s1 = sp;
    s1.wrap = 1;
    L = Layout();
    return do_layout(s, a, page, b, s1, L, err);
  }
  // 1) caracteres e fontes
  for (size_t ri = 0; ri < sp.runs.size(); ++ri) {
    auto& r = sp.runs[ri];
    int src = -1;
    if (!r.srcfont.empty()) {
      auto it = a.font_by_res.find("/" + r.srcfont);
      if (it != a.font_by_res.end()) src = it->second;
    }
    bool same = false;
    const std::map<std::u32string, std::string>* obs = nullptr;
    if (src >= 0) {
      PFont& p = a.fonts[(size_t)src];
      same = norm_family(p.family) == norm_family(r.family) && p.bold == r.bold && p.italic == r.italic && p.m &&
             p.m->measurable && !p.m->vertical;
      if (p.indirect) {
        auto o = s.observed.find(p.og);
        if (o != s.observed.end()) obs = &o->second;
      }
    }
    // a fonte original só serve se codificar o trecho inteiro (misturar
    // subconjunto e fonte nova num mesmo trecho deixaria o texto desigual)
    auto encode = [&](char32_t c) -> std::string {
      PFont& p = a.fonts[(size_t)src];
      if (c == U'\t') c = U' ';
      if (obs) {
        auto o = obs->find(std::u32string(1, c));
        if (o != obs->end()) return o->second;
      }
      auto o = p.reverse.find(c);
      if (o != p.reverse.end()) return o->second;
      if ((c == 0xA0 || c == U' ') && obs) {
        auto o2 = obs->find(c == U' ' ? U"\u00A0" : U" ");
        if (o2 != obs->end()) return o2->second;
      }
      if (c == U' ') {
        auto o3 = p.reverse.find(0xA0);
        if (o3 != p.reverse.end()) return o3->second;
      }
      if (c == U'-' && obs) {
        auto o4 = obs->find(U"\u00AD");
        if (o4 != obs->end()) return o4->second;
      }
      return {};
    };
    // tokens: ligaduras vistas na página ("ti", "fi"…) ou um caractere
    std::vector<std::pair<int, std::string>> tok(r.text.size(), {0, std::string()});
    if (same)
      for (size_t i = 0; i < r.text.size();) {
        if (r.text[i] == U'\n') {
          tok[i] = {1, ""};
          ++i;
          continue;
        }
        int len = 0;
        std::string code;
        for (int n = 3; n >= 2 && obs && !len; --n)
          if (i + (size_t)n <= r.text.size()) {
            auto o = obs->find(r.text.substr(i, (size_t)n));
            if (o != obs->end()) len = n, code = o->second;
          }
        if (!len) {
          code = encode(r.text[i]);
          len = 1;
        }
        if (code.empty()) {
          if (std::getenv("FILUME_EDIT_DEBUG"))
            std::fprintf(stderr, "trecho %zu: '%s' (U+%04X) fora da fonte %s\n", ri,
                         utf8(std::u32string(1, r.text[i])).c_str(), (unsigned)r.text[i],
                         a.fonts[(size_t)src].res.c_str());
          same = false;
          break;
        }
        tok[i] = {len, code};
        i += (size_t)len;
      }
    // árabe: as formas de cada letra dependem das vizinhas; a fonte original
    // (subconjunto com formas fixas) não serve, a moldagem é refeita
    for (char32_t c : r.text)
      if (is_arabic(c)) same = false;
    bool serif = src >= 0 ? a.fonts[(size_t)src].serif : false;
    {
      std::string lf = fl::lower(r.family);
      if (lf.find("serif") != std::string::npos && lf.find("sans") == std::string::npos) serif = true;
      if (lf.find("times") != std::string::npos || lf.find("cambria") != std::string::npos ||
          lf.find("georgia") != std::string::npos || lf.find("caladea") != std::string::npos)
        serif = true;
    }
    NewFont* primary = nullptr;
    bool primary_tried = false;
    std::vector<const FaceInfo*> fb;
    for (size_t ti = 0; ti < r.text.size(); ++ti) {
      char32_t c = r.text[ti];
      Ch ch;
      ch.u = c;
      ch.run = (int)ri;
      if (c == U'\n') {
        ch.hard = true;
        L.chars.push_back(ch);
        continue;
      }
      if (c == U'\t') ch.u = c = U' ';
      if (same) {
        PFont& p = a.fonts[(size_t)src];
        ch.pf = src;
        ch.asc = p.m->ascent * r.size;
        ch.desc = p.m->descent * r.size;
        if (tok[ti].first > 0) {
          std::vector<Metrics::Glyph> gl;
          p.m->decode(tok[ti].second, gl);
          double w = 0;
          for (auto& g : gl) w += g.w * p.m->sx * r.size * b.hs;
          ch.adv = w;
          std::u32string tu;  // o que o ToUnicode da fonte diz destes bytes
          for (auto& g : gl) {
            auto u = p.uni.find(ukey(g.code, g.nbytes));
            if (u != p.uni.end()) tu += u->second;
          }
          std::u32string want = r.text.substr(ti, (size_t)tok[ti].first);
          ch.gl.push_back({tok[ti].second, w, 0, tu == want ? std::u32string() : want});
        }  // demais caracteres de uma ligadura: sem glifo próprio
        L.chars.push_back(ch);
        continue;
      }
      if (!primary_tried) {
        primary_tried = true;
        bool sub = false;
        const FaceInfo* fi = find_face(r.family, r.bold, r.italic, serif, &sub);
        if (fi) primary = new_font(s, fi, err);
        if (fi && sub && !r.family.empty() && r.family != "Type3") {
          std::string w = "A fonte \"" + r.family + "\" não está instalada; usada \"" + fi->family + "\".";
          if (std::find(L.warnings.begin(), L.warnings.end(), w) == L.warnings.end()) L.warnings.push_back(w);
        }
      }
      NewFont* use = nullptr;
      if (primary && (shaper_has(*primary->sh, c) || is_space(c))) {
        use = primary;
      } else {
        if (fb.empty()) fb = fallback_faces(serif, r.bold, r.italic);
        for (const FaceInfo* fi : fb) {
          std::string e2;
          NewFont* nf = new_font(s, fi, e2);
          if (nf && shaper_has(*nf->sh, c)) {
            use = nf;
            break;
          }
        }
      }
      if (!use) {
        char b2[16];
        std::snprintf(b2, sizeof b2, "U+%04X", (unsigned)c);
        err = "Nenhuma fonte disponível tem o caractere \"" + utf8(std::u32string(1, c)) + "\" (" + b2 + ").";
        return false;
      }
      ch.nf = use;
      L.chars.push_back(ch);
    }
  }
  // 2) moldagem dos trechos com fonte nova
  for (size_t i = 0; i < L.chars.size();) {
    if (!L.chars[i].nf) {
      ++i;
      continue;
    }
    size_t j = i;
    while (j < L.chars.size() && L.chars[j].nf == L.chars[i].nf && L.chars[j].run == L.chars[i].run && !L.chars[j].hard)
      ++j;
    NewFont* nf = L.chars[i].nf;
    const SpecRun& r = sp.runs[(size_t)L.chars[i].run];
    std::u32string t;
    for (size_t k = i; k < j; ++k) t += L.chars[k].u == 0xA0 ? U' ' : L.chars[k].u;
    std::vector<ShapedGlyph> sg;
    char32_t miss = 0;
    shape(*nf->sh, t, sg, &miss);
    double scale = r.size / 1000.0;
    for (size_t k = i; k < j; ++k) {
      L.chars[k].asc = nf->asc * scale;
      L.chars[k].desc = nf->desc_m * scale;
    }
    for (auto& g : sg) {
      size_t ci = i + std::min<size_t>(g.cluster, j - i - 1);
      Ch& ch = L.chars[ci];
      std::string bytes;
      bytes += (char)((g.gid >> 8) & 0xFF);
      bytes += (char)(g.gid & 0xFF);
      double natural = shaper_width(*nf->sh, g.gid) * scale * b.hs;
      ch.gl.push_back({bytes, natural, g.dx * scale * b.hs});
      ch.adv += g.adv * scale * b.hs;
      if (!nf->gids.count(g.gid)) nf->gids.insert(g.gid), nf->dirty = true;
      // texto do agrupamento
      std::u32string cl;
      size_t end = j - i;
      for (auto& h : sg)
        if (h.cluster > g.cluster) end = std::min<size_t>(end, h.cluster);
      cl = t.substr(g.cluster, end - g.cluster);
      if (!nf->uni.count(g.gid) && !cl.empty()) nf->uni[g.gid] = cl, nf->dirty = true;
    }
    L.used.insert(nf);
    i = j;
  }
  for (auto& c : L.chars)
    if (c.pf >= 0) L.reused.insert(c.pf);

  // 3) quebra de linhas
  double x_left = b.x0, x_right = b.x1;
  if (b.lines.size() == 1 && b.mark < 0 && b.cell < 0) {
    // uma linha só: pode crescer até a margem simétrica (sem invadir outra coluna)
    R crop = b.frame >= 0 ? transform(a.crop, a.frames[(size_t)b.frame]) : a.crop;
    double margin = std::max(0.0, b.x0 - crop.x0);
    if (b.frame >= 0) margin = std::min(margin, 36.0);  // texto girado na lateral: margem não é simétrica
    double lim_r = crop.x1 - margin, lim_l = crop.x0 + std::max(0.0, crop.x1 - b.x1);
    auto& me = a.lines[(size_t)b.lines[0]];
    for (auto& o : a.lines) {
      if (&o == &me || o.frame != me.frame) continue;
      if (o.y + o.asc < me.y + me.desc || o.y + o.desc > me.y + me.asc) continue;
      if (o.x0 >= me.x1) lim_r = std::min(lim_r, o.x0 - 0.5 * me.size);
      if (o.x1 <= me.x0) lim_l = std::max(lim_l, o.x1 + 0.5 * me.size);
    }
    if (sp.align == AL_LEFT || sp.align == AL_JUSTIFY) x_right = std::max(b.x1, lim_r);
    if (sp.align == AL_RIGHT) x_left = std::min(b.x0, lim_l);
    if (sp.align == AL_CENTER) {
      double c = (b.x0 + b.x1) / 2;
      double half = std::max((b.x1 - b.x0) / 2, std::min(c - lim_l, lim_r - c));
      x_left = c - half, x_right = c + half;
    }
  }
  double W = x_right - x_left;
  if (W < 4) W = 4;
  double tolW = W * 1.012 + 0.2;  // a fonte original costuma ter kerning
  // disposição do texto: cada linha ocupa um trecho livre (os dois lados do objeto)
  struct Slot {
    double x0, x1, y;
  };
  std::vector<Slot> slots;
  bool slot_mode = sp.wrap == 1;
  double wsize = b.size > 0 ? b.size : 12, wasc = 0, wdesc = 0;
  if (slot_mode) {
    for (auto& r : sp.runs) wsize = std::max(wsize, r.size);
    for (auto& c : L.chars) wasc = std::max(wasc, c.asc), wdesc = std::min(wdesc, c.desc);
    if (wasc <= 0) wasc = 0.8 * wsize;
    if (wdesc >= 0) wdesc = -0.22 * wsize;
  }
  double sy0 = b.nat > b.first_base + 0.5 ? b.nat : b.first_base;
  double wpitch = sp.lh * wsize, sy = sy0, minw = std::max(3.0 * wsize, 0.12 * W);
  std::vector<std::pair<double, double>> row;
  size_t row_i = 0;
  auto slot_at = [&](size_t k) -> Slot {
    while (slots.size() <= k) {
      if (row_i >= row.size()) {
        if (!slots.empty()) sy -= wpitch;
        row = wrap_free(a.wraps, b.tbox, x_left, x_right, sy + wdesc, sy + wasc, minw);
        // linha toda ocupada (objeto no caminho): desce até achar espaço
        for (int guard = 0; row.empty() && guard < 400 && sy > a.crop.y0 - 2 * wpitch; ++guard) {
          sy -= 0.25 * wpitch;
          row = wrap_free(a.wraps, b.tbox, x_left, x_right, sy + wdesc, sy + wasc, minw);
        }
        if (row.empty()) row = {{x_left, x_right}};
        row_i = 0;
      }
      slots.push_back({row[row_i].first, row[row_i].second, sy});
      if (std::getenv("FILUME_WRAP_DEBUG")) std::fprintf(stderr, "slot %zu y=%.1f x=[%.1f %.1f] rowsegs=%zu\n", slots.size() - 1, sy, row[row_i].first, row[row_i].second, row.size());
      ++row_i;
    }
    return slots[k];
  };
  auto tol_at = [&](size_t k) {
    if (!slot_mode) return tolW;
    Slot sl = slot_at(k);
    return (sl.x1 - sl.x0) * 1.012 + 0.2;
  };
  // linhas antes do ponto editado mantêm as quebras originais (o texto que o
  // usuário não mexeu não muda de lugar)
  std::vector<int> keep;
  // linhas originais: início de cada uma e quanto do texto ficou igual (P)
  std::vector<int> ostart;
  size_t same_upto = 0, orig_len = 0;
  {
    std::vector<int> ob;
    std::u32string orig = block_text_breaks(a, b, ob, &ostart);
    orig_len = orig.size();
    size_t P = 0;
    // tamanhos originais por caractere (mudar o tamanho refaz as quebras)
    std::vector<double> osz;
    std::vector<const RunOut*> orun;
    auto oruns = block_runs(a, b);
    for (auto& r : oruns)
      for (size_t k = 0; k < r.text.size(); ++k) osz.push_back(r.size), orun.push_back(&r);
    // mesmo estilo do original (fonte, negrito, itálico, cor, sublinhado)?
    auto same_style = [&](size_t P) -> bool {
      if (P >= orun.size()) return true;
      const RunOut& o = *orun[P];
      const SpecRun& r = sp.runs[(size_t)L.chars[P].run];
      if (std::fabs(o.size - r.size) >= 0.05 || o.underline != r.underline) return false;
      const PFont& pf = a.fonts[(size_t)o.font];
      std::string res = pf.res.size() > 1 && pf.res[0] == '/' ? pf.res.substr(1) : pf.res;
      if (!r.srcfont.empty() && r.srcfont != res) return false;
      if (norm_family(pf.family) != norm_family(r.family) || pf.bold != r.bold || pf.italic != r.italic) return false;
      bool known = false;
      uint32_t rgb = color_of(a.colors[(size_t)o.color], &known);
      return !known || rgb == r.rgb;
    };
    while (P < orig.size() && P < L.chars.size() && orig[P] == (L.chars[P].hard ? U'\n' : L.chars[P].u) && same_style(P))
      ++P;
    if (sp.indent != b.indent && std::fabs(sp.indent - b.indent) > 0.5) P = 0;
    same_upto = P;
    for (int bk : ob)
      if ((size_t)bk <= P && !sp.rewrap && sp.wrap != 1) keep.push_back(bk);
  }
  {
    LayLine cur;
    cur.from = 0;
    double x = sp.indent;
    int last_break = -1;  // índice após o último espaço
    bool para_start = true;
    auto finish = [&](int to, bool hard) {
      LayLine l;
      l.from = cur.from;
      l.to = to;
      l.hard = hard;
      L.lines.push_back(l);
      cur.from = to;
      para_start = false;
      (void)para_start;
    };
    for (int i = 0; i < (int)L.chars.size(); ++i) {
      Ch& c = L.chars[(size_t)i];
      if (c.hard) {
        finish(i + 1, true);
        x = 0;
        last_break = -1;
        continue;
      }
      if (!keep.empty() && i == keep.front() && i > cur.from) {
        keep.erase(keep.begin());
        finish(i, false);
        x = 0;
        last_break = -1;
      }
      while (!keep.empty() && keep.front() < i) keep.erase(keep.begin());
      bool sp_c = is_space(c.u) && c.u != 0xA0;
      // CJK: pode quebrar entre ideogramas (respeitando kinsoku)
      if (i > cur.from && !sp_c) {
        char32_t pu = L.chars[(size_t)i - 1].u;
        if ((is_cjk(c.u) || is_cjk(pu)) && !L.chars[(size_t)i - 1].hard && !is_space(pu) && !no_line_start(c.u) &&
            !no_line_end(pu))
          last_break = i;
      }
      // linha original preservada: confia na quebra original (até 8% de folga
      // para diferenças de medida; além disso a formatação mudou)
      bool kept_line = !keep.empty() && x + c.adv <= W * 1.08 + 0.2;
      if (!sp_c && !kept_line && x + c.adv > tol_at(L.lines.size()) && i > cur.from) {
        int at = last_break > cur.from ? last_break : i;
        finish(at, false);
        x = 0;
        for (int k = at; k < i; ++k) x += L.chars[(size_t)k].adv;
        last_break = -1;
      }
      x += c.adv;
      if (sp_c) last_break = i + 1;
    }
    if (cur.from < (int)L.chars.size() || L.lines.empty()) finish((int)L.chars.size(), true);
    else L.lines.back().hard = true;
    L.lines.back().hard = true;
  }
  // 4) medidas e posições
  bool rtl_par = false;  // direção do parágrafo: a da primeira letra forte
  for (auto& c : L.chars) {
    if (is_rtl(c.u)) {
      rtl_par = true;
      break;
    }
    if (is_ltr_strong(c.u)) break;
  }
  double y = b.first_base;
  double prev_size = 0;
  // mesma entrelinha do original? (senão o usuário mudou o espaçamento)
  bool same_lh = b.size <= 0 || b.pitch <= 0 || std::fabs(sp.lh - b.pitch / b.size) < 0.015 || b.lines.size() < 2;
  size_t nchars = L.chars.size();
  // linha igual à original (mesmo texto, mesmas quebras e tamanhos): fica onde estava
  auto same_line = [&](size_t li) -> bool {
    if (li >= ostart.size() || li >= b.lines.size()) return false;
    const LayLine& l = L.lines[li];
    int oend = li + 1 < ostart.size() ? ostart[li + 1] : (int)orig_len;
    if (l.from != ostart[li] || l.to != oend) return false;
    return (size_t)l.to <= same_upto || (same_upto == orig_len && nchars == orig_len);
  };
  bool all_same_before = true;
  // coluna de texto vertical (um caractere por linha): espaçamento uniforme como antes
  if (b.lines.size() >= 4) {
    bool vert = true;
    for (int li : b.lines)
      if (a.lines[(size_t)li].x1 - a.lines[(size_t)li].x0 > 1.6 * a.lines[(size_t)li].size) vert = false;
    if (vert) same_lh = false;
  }
  for (size_t li = 0; li < L.lines.size(); ++li) {
    LayLine& l = L.lines[li];
    int end = l.to;
    // espaços finais e quebra não contam
    int vis_end = end;
    while (vis_end > l.from && (L.chars[(size_t)vis_end - 1].hard || (is_space(L.chars[(size_t)vis_end - 1].u) && L.chars[(size_t)vis_end - 1].u != 0xA0)))
      --vis_end;
    double w = 0, asc = 0, desc = 0, size = 0;
    int spaces = 0;
    for (int k = l.from; k < end; ++k) {
      Ch& c = L.chars[(size_t)k];
      if (k < vis_end) {
        w += c.adv;
        if (is_space(c.u) && c.u != 0xA0) ++spaces;
      }
      asc = std::max(asc, c.asc);
      desc = std::min(desc, c.desc);
      if (!c.hard) size = std::max(size, sp.runs[(size_t)c.run].size);
    }
    if (size <= 0) size = prev_size > 0 ? prev_size : b.size;
    if (asc <= 0) asc = 0.8 * size;
    if (desc >= 0) desc = -0.2 * size;
    l.width = w;
    l.asc = asc;
    l.desc = desc;
    l.size = size;
    l.spaces = spaces;
    bool same = same_line(li) && all_same_before && !slot_mode;
    all_same_before = same;
    const Line* ol = li < b.lines.size() ? &a.lines[(size_t)b.lines[li]] : nullptr;
    if (same && b.frame < 0 && same_lh) {
      y = ol->y;
      l.orig = (int)li;
    } else if (li > 0 && same_lh && b.frame < 0 && ol && std::fabs(ol->size - size) < 0.05) {
      // segue o espaçamento original desta linha (parágrafos colados no mesmo bloco)
      double gap = a.lines[(size_t)b.lines[li - 1]].y - ol->y;
      y -= (gap > 0.5 * size && gap < 3 * size) ? gap : sp.lh * size;
    } else if (li > 0) {
      y -= sp.lh * size;
    } else {
      // fonte maior/menor na 1ª linha: mantém o topo do parágrafo
      double old_asc = b.lines.empty() ? 0 : a.lines[(size_t)b.lines[0]].asc;
      if (old_asc > 0 && std::fabs(size - a.lines[(size_t)b.lines[0]].size) > 0.05) y -= asc - old_asc;
    }
    double xl = x_left, xr = x_right;
    if (slot_mode) {
      Slot sl = slot_at(li);
      y = sl.y, xl = sl.x0, xr = sl.x1;
    }
    l.y = y;
    prev_size = size;
    bool first = li == 0;
    double avail = (xr - xl) - (first ? sp.indent : 0);
    switch (sp.align) {
      case AL_RIGHT: l.x = xr - w; break;
      case AL_CENTER: l.x = (xl + xr) / 2 - w / 2; break;
      default: l.x = xl + (first ? sp.indent : 0);
    }
    if (same && ol && b.frame < 0 && !(b.mkind > 0 && li == 0) && (sp.align == AL_LEFT || sp.align == AL_JUSTIFY) && sp.align == b.align) l.x = ol->x0;
    if (sp.align == AL_JUSTIFY && !l.hard && spaces > 0) {
      double extra = (avail - w) / spaces;
      if (extra > -0.3 * size && extra < 3 * size) l.extra = extra;
    }
    double x = l.x;
    for (int k = l.from; k < end; ++k) {
      Ch& c = L.chars[(size_t)k];
      c.x = x;
      c.line = (int)li;
      x += c.adv;
      if (k < vis_end && is_space(c.u) && c.u != 0xA0) x += l.extra;
    }
    // ordem visual (bidi): reposiciona os caracteres da linha
    if (vis_end > l.from) {
      std::vector<char32_t> u;
      bool any = false;
      for (int k = l.from; k < vis_end; ++k) u.push_back(L.chars[(size_t)k].u), any = any || is_rtl(L.chars[(size_t)k].u);
      if (any || rtl_par) {
        std::vector<double> wd;
        for (int k = l.from; k < vis_end; ++k)
          wd.push_back(k + 1 < vis_end ? L.chars[(size_t)k + 1].x - L.chars[(size_t)k].x : L.chars[(size_t)k].adv);
        auto lev = bidi_levels(u, rtl_par);
        std::vector<int> order(u.size());
        for (size_t i = 0; i < order.size(); ++i) order[i] = (int)i;
        bidi_reverse(order, lev, true);
        double px = l.x;
        int vi = 0;
        for (int i : order) L.chars[(size_t)(l.from + i)].x = px, L.chars[(size_t)(l.from + i)].vis = vi++, px += wd[(size_t)i];
      }
    }
    L.box.add(l.x, l.y + l.desc);
    L.box.add(std::max(l.x + std::max(w + (l.extra * spaces), 0.0), l.x + 0.1), l.y + l.asc);
  }
  if (slot_mode && !slots.empty() && slots[0].y < sy0 - 0.5) L.nat = sy0;
  // texto vertical (um caractere por linha, empilhado): a coluna cresce para
  // baixo; o texto não passa para a coluna seguinte
  if (b.lines.size() >= 4 && L.lines.size() > b.lines.size()) {
    bool vert = true;
    for (int li : b.lines) {
      const Line& ln = a.lines[(size_t)li];
      if (ln.x1 - ln.x0 > 1.6 * ln.size) vert = false;
    }
    if (vert) {
      std::string w = "Texto vertical: a coluna editada ficou mais comprida; o texto não passa para a coluna seguinte.";
      if (std::find(L.warnings.begin(), L.warnings.end(), w) == L.warnings.end()) L.warnings.push_back(w);
    }
  }
  // 5) conteúdo
  std::vector<GOut> gs;
  std::string under;
  for (size_t li = 0; li < L.lines.size(); ++li) {
    LayLine& l = L.lines[li];
    int vis_end = l.to;
    while (vis_end > l.from && (L.chars[(size_t)vis_end - 1].hard || (is_space(L.chars[(size_t)vis_end - 1].u) && L.chars[(size_t)vis_end - 1].u != 0xA0)))
      --vis_end;
    if (l.orig >= 0 && l.orig < (int)b.lines.size() && std::fabs(l.x - a.lines[(size_t)b.lines[(size_t)l.orig]].x0) < 0.01) {
      // linha intacta: os mesmos glifos, nas mesmas posições (inclui kerning original)
      for (int gi : a.lines[(size_t)b.lines[(size_t)l.orig]].g) {
        auto& g = a.glyphs[(size_t)gi];
        if (g.marker) continue;
        GOut o;
        o.font = a.fonts[(size_t)g.font].res;
        o.size = g.size;
        o.hs = g.hs;
        o.color = a.colors[(size_t)g.color];
        o.bytes = g.bytes;
        o.x = g.x;
        o.y = g.y;
        o.natural = g.adv;
        gs.push_back(o);
      }
      for (int k = l.from; k < vis_end; ++k) {
        Ch& c = L.chars[(size_t)k];
        const SpecRun& r = sp.runs[(size_t)c.run];
        if (!r.underline) continue;
        std::string color = rgb_op(r.rgb);
        double upos = -0.1 * r.size, uth = 0.05 * r.size;
        double x1 = c.x + c.adv + ((is_space(c.u) && k + 1 < vis_end) ? l.extra : 0);
        R ur{c.x, l.y + upos - uth / 2, x1, l.y + upos + uth / 2};
        under += color + "\n" + rect_op(ur);
      }
      continue;
    }
    for (int k = l.from; k < vis_end; ++k) {
      Ch& c = L.chars[(size_t)k];
      const SpecRun& r = sp.runs[(size_t)c.run];
      std::string font = c.pf >= 0 ? a.fonts[(size_t)c.pf].res : res_name(s, c.nf, page);
      std::string color;
      // cor original quando é a mesma
      for (size_t ci = 0; ci < a.colors.size() && color.empty(); ++ci) {
        bool known = false;
        uint32_t rgb = color_of(a.colors[ci], &known);
        if (known && rgb == r.rgb) color = a.colors[ci];
      }
      if (color.empty()) color = rgb_op(r.rgb);
      double pen = c.x;
      for (auto& g : c.gl) {
        GOut o;
        o.font = font;
        o.size = r.size;
        o.hs = b.hs;
        o.color = color;
        o.bytes = g.bytes;
        o.x = pen + g.dx;
        o.y = l.y;
        o.natural = g.natural;
        o.vis = c.vis;
        o.actual = g.actual;
        gs.push_back(o);
        pen += g.natural;  // aproximação; a posição de cada glifo vem de c.x
      }
      // posição exata dos glifos seguintes do mesmo caractere: avanço moldado
      if (c.gl.size() > 1) {
        double p2 = c.x;
        size_t base = gs.size() - c.gl.size();
        for (size_t t = 0; t < c.gl.size(); ++t) {
          gs[base + t].x = p2 + c.gl[t].dx;
          p2 += c.gl[t].natural;
        }
      }
      if (r.underline) {
        double upos = -0.1 * r.size, uth = 0.05 * r.size;
        if (c.nf) upos = c.nf->ul_pos * r.size / 1000, uth = c.nf->ul_th * r.size / 1000;
        double x1 = c.x + c.adv + ((is_space(c.u) && k + 1 < vis_end) ? l.extra : 0);
        R ur{c.x, l.y + upos - uth / 2, x1, l.y + upos + uth / 2};
        under += color + "\n" + rect_op(ur);
      }
    }
  }
  // linhas com texto da direita para a esquerda: glifos em ordem visual
  // (como o LibreOffice e o Chrome gravam; os extratores esperam isso)
  for (size_t i = 0; i < gs.size();) {
    size_t j = i + 1;
    bool back = false;
    while (j < gs.size() && std::fabs(gs[j].y - gs[i].y) < 1e-6) {
      if (gs[j].x < gs[j - 1].x - 0.5 * gs[j].size) back = true;
      ++j;
    }
    if (back)
      std::stable_sort(gs.begin() + (long)i, gs.begin() + (long)j, [](const GOut& p, const GOut& q) {
        if (std::fabs(p.x - q.x) > 1e-3) return p.x < q.x;
        return p.vis < q.vis;
      });
    i = j;
  }
  L.content = write_glyphs(gs) + under;
  return true;
}

// Reemite glifos originais deslocados (empurrar parágrafos para baixo).
std::string shifted_content(const Analysis& a, const Block& b, double dy, bool skip_marker = false) {
  std::vector<GOut> gs;
  for (int li : b.lines) {
    auto& L = a.lines[(size_t)li];
    for (int gi : L.g) {
      auto& g = a.glyphs[(size_t)gi];
      if (skip_marker && g.marker) continue;
      GOut o;
      o.font = a.fonts[(size_t)g.font].res;
      o.size = g.size;
      o.hs = g.hs;
      o.color = a.colors[(size_t)g.color];
      o.bytes = g.bytes;
      o.x = g.x;
      o.y = g.y + dy;
      o.natural = g.adv;
      gs.push_back(o);
    }
  }
  std::string s = write_glyphs(gs);
  for (int ri : b.rects) {
    auto& r = a.rects[(size_t)ri];
    R box = r.box;
    box.y0 += dy, box.y1 += dy;
    s += a.colors[(size_t)r.color] + "\n" + rect_op(box);
  }
  return s;
}

// Marcador do item de lista, redesenhado no mesmo lugar (fica dentro do parágrafo marcado).
std::string marker_content(const Analysis& a, const Block& b) {
  if (b.lines.empty()) return "";
  std::vector<GOut> gs;
  for (int gi : a.lines[(size_t)b.lines[0]].mg) {
    auto& g = a.glyphs[(size_t)gi];
    GOut o;
    o.font = a.fonts[(size_t)g.font].res;
    o.size = g.size;
    o.hs = g.hs;
    o.color = a.colors[(size_t)g.color];
    o.bytes = g.bytes;
    o.x = g.x;
    o.y = g.y;
    o.natural = g.adv;
    gs.push_back(o);
  }
  return gs.empty() ? "" : write_glyphs(gs);
}

// Próximo marcador numérico: "3." + 2 -> "5."; "b)" + 1 -> "c)"; "iv." + 1 -> "v.".
std::u32string bump_marker(const std::u32string& m, int by) {
  size_t a0 = 0, a1 = m.size();
  while (a0 < m.size() && !std::iswalnum((wint_t)m[a0])) ++a0;
  // último componente ("1.2." -> "2")
  size_t e = a1;
  while (e > a0 && !std::iswalnum((wint_t)m[e - 1])) --e;
  size_t st = e;
  while (st > a0 && std::iswalnum((wint_t)m[st - 1])) --st;
  std::u32string core = m.substr(st, e - st), pre = m.substr(0, st), suf = m.substr(e);
  if (core.empty()) return m;
  bool digits = std::all_of(core.begin(), core.end(), [](char32_t c) { return c >= U'0' && c <= U'9'; });
  if (digits) {
    long v = 0;
    for (char32_t c : core) v = v * 10 + (c - U'0');
    return pre + utf32(std::to_string(std::max(0L, v + by))) + suf;
  }
  static const std::u32string R = U"ivxlc";
  bool roman = core.size() > 1 || (core.size() == 1 && R.find(core[0] | 0x20) != std::u32string::npos && core[0] != U'c' && core[0] != U'l');
  bool upper = core[0] >= U'A' && core[0] <= U'Z';
  if (roman && std::all_of(core.begin(), core.end(), [](char32_t c) { return R.find(c | 0x20) != std::u32string::npos; })) {
    auto val = [](char32_t c) { switch (c | 0x20) { case U'i': return 1; case U'v': return 5; case U'x': return 10; case U'l': return 50; default: return 100; } };
    int v = 0;
    for (size_t i = 0; i < core.size(); ++i) {
      int x = val(core[i]);
      v += (i + 1 < core.size() && val(core[i + 1]) > x) ? -x : x;
    }
    v = std::max(1, v + by);
    static const std::pair<int, const char*> T[] = {{100, "c"}, {90, "xc"}, {50, "l"}, {40, "xl"}, {10, "x"}, {9, "ix"}, {5, "v"}, {4, "iv"}, {1, "i"}};
    std::string o;
    for (auto& [n, t] : T)
      while (v >= n) o += t, v -= n;
    std::u32string u = utf32(o);
    if (upper)
      for (auto& c : u) c = c - 0x20;
    return pre + u + suf;
  }
  if (core.size() == 1) {
    char32_t base = upper ? U'A' : U'a';
    int v = (int)(core[0] - base) + by;
    v = std::clamp(v, 0, 25);
    return pre + std::u32string(1, base + (char32_t)v) + suf;
  }
  return m;
}

// Marcador de um item novo (ou renumerado) de uma lista na linha de base y.
// Marcador de glifo: os mesmos glifos; número: texto novo na fonte do marcador.
std::string list_marker(Session& s, Analysis& a, int page, const Block& b, int by, double y, std::set<NewFont*>& used,
                        R& box) {
  if (b.lines.empty()) return "";
  auto& L0 = a.lines[(size_t)b.lines[0]];
  if (L0.mpath >= 0) {
    // marcador desenhado: círculo/quadrado na mesma cor e tamanho
    auto& p = a.paths[(size_t)L0.mpath];
    double dy = y - L0.y;
    R r = p.box;
    r.y0 += dy, r.y1 += dy;
    box.add(r.x0, r.y0), box.add(r.x1, r.y1);
    std::string col = p.fill ? a.colors[(size_t)p.fill_color] : a.colors[(size_t)p.stroke_color];
    double cx = (r.x0 + r.x1) / 2, cy = (r.y0 + r.y1) / 2, rx = (r.x1 - r.x0) / 2, ry = (r.y1 - r.y0) / 2;
    if (!p.curves) return "q " + col + "\n" + rect_op(r) + "Q\n";
    const double k = 0.5523;
    std::string o = "q " + col + "\n" + num(cx + rx) + " " + num(cy) + " m\n";
    o += num(cx + rx) + " " + num(cy + k * ry) + " " + num(cx + k * rx) + " " + num(cy + ry) + " " + num(cx) + " " + num(cy + ry) + " c\n";
    o += num(cx - k * rx) + " " + num(cy + ry) + " " + num(cx - rx) + " " + num(cy + k * ry) + " " + num(cx - rx) + " " + num(cy) + " c\n";
    o += num(cx - rx) + " " + num(cy - k * ry) + " " + num(cx - k * rx) + " " + num(cy - ry) + " " + num(cx) + " " + num(cy - ry) + " c\n";
    o += num(cx + k * rx) + " " + num(cy - ry) + " " + num(cx + rx) + " " + num(cy - k * ry) + " " + num(cx + rx) + " " + num(cy) + " c\n";
    return o + (p.fill ? "f" : "S") + "\nQ\n";
  }
  if (L0.mg.empty()) return "";
  if (b.mkind == 1 || by == 0) {
    std::vector<GOut> gs;
    for (int gi : L0.mg) {
      auto& g = a.glyphs[(size_t)gi];
      GOut o;
      o.font = a.fonts[(size_t)g.font].res;
      o.size = g.size, o.hs = g.hs;
      o.color = a.colors[(size_t)g.color];
      o.bytes = g.bytes;
      o.x = g.x, o.y = g.y - L0.y + y;
      o.natural = g.adv;
      gs.push_back(o);
      box.add(g.x, o.y + g.desc), box.add(g.x + g.adv, o.y + g.asc);
    }
    return write_glyphs(gs);
  }
  // número: diagrama o texto novo na fonte do marcador
  auto& g = a.glyphs[(size_t)L0.mg.front()];
  auto& f = a.fonts[(size_t)g.font];
  Spec ms;
  SpecRun r;
  r.family = f.family, r.bold = f.bold, r.italic = f.italic, r.size = g.size;
  bool known = false;
  r.rgb = color_of(a.colors[(size_t)g.color], &known);
  { const std::string& k = f.key.empty() ? f.res : f.key; r.srcfont = k.size() > 1 ? k.substr(1) : ""; }
  r.text = bump_marker(b.mtext, by);
  ms.runs.push_back(r);
  Block t = b;
  t.lines.clear();
  t.mark = -1, t.cell = -1, t.indent = 0, t.mkind = 0;
  t.x0 = b.mx, t.x1 = b.tx + 400;
  t.first_base = y;
  Layout ml;
  std::string err;
  if (!do_layout(s, a, page, t, ms, ml, err)) return "";
  used.insert(ml.used.begin(), ml.used.end());
  if (!ml.box.empty()) box.add(ml.box.x0, ml.box.y0), box.add(ml.box.x1, ml.box.y1);
  return ml.content;
}

std::string block_dict(int align, double lh, double indent, double x0, double x1, const std::vector<int>& hard) {
  static const char* al[] = {"/L", "/C", "/R", "/J"};
  std::string d = "<< /Al " + std::string(al[align]) + " /LH " + num(lh) + " /Ind " + num(indent) + " /BB [" + num(x0) +
                  " " + num(x1) + "]";
  if (!hard.empty()) {
    d += " /HB [";
    for (int h : hard) d += std::to_string(h) + " ";
    d += "]";
  }
  return d + " >>";
}

void remove_block(const Analysis& a, const Block& b, Plan& plan) {
  if (b.mark >= 0) {
    plan.drop_marks.insert(b.mark);
    return;
  }
  for (int li : b.lines)
    for (int gi : a.lines[(size_t)li].g) {
      auto& g = a.glyphs[(size_t)gi];
      plan.remove[g.op].insert(g.gi);
    }
  for (int ri : b.rects) {
    auto& r = a.rects[(size_t)ri];
    plan.drop_ops.insert(r.paint_op);
  }
}

// Insere `body` no ponto do bloco (ou no fim da página, se cortado/sem ponto).
void place(const Analysis& a, const Block& b, const std::string& body, const std::string& dict, const R& newbox,
           Plan& plan) {
  const auto& cm = b.frame >= 0 ? a.fctx[(size_t)b.frame] : a.ctx;
  auto it = cm.find(b.anchor);
  bool ok = it != cm.end();
  if (ok) {
    M inv;
    if (!it->second.ctm.invert(inv)) ok = false;
    R clip = it->second.clip;
    if (!clip.empty() && !newbox.inside(clip, 2.0)) ok = false;
  }
  if (ok)
    plan.before[b.anchor] += wrap(body, it->second, true, dict);
  else if (b.frame >= 0)
    plan.append += wrap(body, Ctx{a.frames[(size_t)b.frame], big_rect()}, true, dict);
  else
    plan.append += wrap(body, Ctx{}, false, dict);
}

// Caixa de um parágrafo (ou trecho) nas coordenadas da página.
R to_page(const Analysis& a, int frame, const R& r) {
  if (frame < 0 || r.empty()) return r;
  M inv;
  if (!a.frames[(size_t)frame].invert(inv)) return r;
  return transform(r, inv);
}

double block_bottom(const Analysis& a, const Block& b) { return b.box.y0; }

// Quanto e onde a página precisa abrir espaço depois de editar um parágrafo.
// fluxo entre páginas: o texto pode passar do fim da página (depois vai para a seguinte)
thread_local bool g_overflow_ok = false;
thread_local double g_flow_floor = -1e18;  // fluxo: abaixo daqui (rodapé) nada se mexe
thread_local std::vector<R> g_flow_fixed;  // fluxo: rodapé e filetes (não se mexem nunca)

struct Grow {
  double delta = 0;      // quanto descer (pt)
  double cut = 0;        // o que está abaixo de cut desce
  double x0 = 0, x1 = 0; // faixa horizontal afetada
  bool stretch = false;  // desenhos que atravessam o corte esticam (bordas de tabela)
  R region;              // só esticam desenhos dentro desta área (a tabela)
  double pitch = 12;
};

bool page_has_columns(const Analysis& a) {
  for (size_t i = 0; i < a.blocks.size(); ++i)
    for (size_t j = i + 1; j < a.blocks.size(); ++j) {
      if (a.blocks[i].cell >= 0 || a.blocks[j].cell >= 0 || a.blocks[i].frame >= 0 || a.blocks[j].frame >= 0) continue;
      auto& p = a.blocks[i].box;
      auto& q = a.blocks[j].box;
      double vo = std::min(p.y1, q.y1) - std::max(p.y0, q.y0);
      double hmin = std::min(p.y1 - p.y0, q.y1 - q.y0);
      if (vo > 0.5 * hmin && (p.x1 < q.x0 || q.x1 < p.x0)) return true;
    }
  return false;
}

Grow grow_of(const Analysis& a, int block, const R& newbox) {
  const Block& b = a.blocks[(size_t)block];
  Grow g;
  if (b.frame >= 0) return g;  // texto girado: nada desce
  g.delta = block_bottom(a, b) - newbox.y0;
  g.cut = b.box.y0 + 0.2 * b.size;
  g.pitch = b.pitch > 0 ? b.pitch : 1.2 * b.size;
  if (page_has_columns(a)) {
    g.x0 = b.box.x0, g.x1 = b.box.x1;
  } else {
    g.x0 = a.crop.x0, g.x1 = a.crop.x1;
  }
  if (b.cell >= 0) {
    // célula de tabela: a linha da tabela cresce se o texto passar do fundo da célula
    auto& c = a.cells[(size_t)b.cell];
    auto& t = a.tables[(size_t)c.table];
    bool below = false;
    for (auto& o : a.blocks)
      if (&o != &b && o.cell == b.cell && o.box.y1 <= b.box.y0 + 0.5) below = true;
    double padv = std::clamp(c.box.y1 - b.box.y1, 0.5, 8.0);
    if (!below) {
      g.delta = (c.box.y0 + padv) - newbox.y0;
      g.cut = c.box.y0 + 1.0;
    } else {
      g.cut = b.box.y0 + 0.2 * b.size;
    }
    g.stretch = true;
    g.region = t.box;
    if (page_has_columns(a)) g.x0 = std::min(g.x0, t.box.x0), g.x1 = std::max(g.x1, t.box.x1);
    if (g.x0 > t.box.x0 - 1 || g.x1 < t.box.x1 + 1) g.x0 = std::min(g.x0, t.box.x0 - 1), g.x1 = std::max(g.x1, t.box.x1 + 1);
  }
  return g;
}

// Monta o deslocamento: o que está abaixo do corte na faixa desce; espaço
// livre grande absorve parte do deslocamento; rodapé fica no lugar.
bool plan_shift(const Analysis& a, int block, const Grow& gr, Plan& plan, std::vector<std::pair<int, double>>& shifts,
                std::vector<std::pair<int, double>>& ashifts, std::vector<std::string>& warnings, std::vector<R>& dirty,
                std::string& why) {
  static const Block none{};
  const Block& b = block >= 0 ? a.blocks[(size_t)block] : none;
  double zx0 = gr.x0, zx1 = gr.x1, cut = gr.cut;
  auto inside_x = [&](const R& r) { return r.x0 >= zx0 - 2 && r.x1 <= zx1 + 2; };
  // figura mais larga que a coluna (cobre a faixa toda): desce junto
  auto spans_x = [&](const R& r) { return r.x0 <= zx0 + 2 && r.x1 >= zx1 - 2; };
  auto overlaps_x = [&](const R& r) { return !(r.x1 < zx0 || r.x0 > zx1); };
  auto stretchable = [&](const R& r) {
    return gr.stretch && !gr.region.empty() && r.inside(gr.region, 2.5) && r.y0 < cut && r.y1 > cut;
  };
  std::set<int> own_rects;
  for (int ri : b.rects) own_rects.insert(a.rects[(size_t)ri].paint_op);
  // fluxo: o rodapé fica, mesmo quando o texto que passou do fim encosta nele
  auto fixed = [&](const R& r) {
    for (auto& f : g_flow_fixed)
      if (std::fabs(r.y0 - f.y0) < 1.0 && std::fabs(r.y1 - f.y1) < 1.0 && r.x0 < f.x1 + 8 && r.x1 > f.x0 - 8) return true;
    return false;
  };
  struct It {
    double top, bottom;
  };
  std::vector<It> items;
  std::vector<int> bl, pl, il, al;
  for (size_t k = 0; k < a.blocks.size(); ++k) {
    if ((int)k == block) continue;
    auto& o = a.blocks[k];
    if (o.frame >= 0) {
      R pb = to_page(a, o.frame, o.box);
      if (pb.y0 < cut && overlaps_x(pb))
        warnings.push_back("Um texto girado abaixo não foi movido e pode ficar sobreposto.");
      continue;
    }
    if (o.box.y1 > cut || !overlaps_x(o.box)) continue;
    if (o.tbox >= 0) continue;  // texto de caixa de texto: anda com a caixa (posição fixa)
    if (fixed(o.box)) continue;
    bl.push_back((int)k);
    items.push_back({o.box.y1, o.box.y0});
  }
  for (size_t k = 0; k < a.paths.size(); ++k) {
    auto& p = a.paths[k];
    if (own_rects.count(p.paint_op) || !(inside_x(p.box) || spans_x(p.box)) || fixed(p.box)) continue;
    if (gr.delta < 0 && p.in_obj) continue;  // objeto já editado: posição fixa na página
    if (!b.box.empty() && b.box.inside(p.box, 0.5) && !stretchable(p.box)) continue;  // moldura/fundo que contém o parágrafo
    if (p.box.y1 <= cut + 0.5) {
      pl.push_back((int)k);
      if (!p.clip) items.push_back({p.box.y1, p.box.y0});
    } else if (stretchable(p.box)) {
      pl.push_back((int)k);
    }
  }
  for (size_t k = 0; k < a.images.size(); ++k) {
    auto& im = a.images[k];
    if (!(inside_x(im.box) || spans_x(im.box)) || fixed(im.box)) continue;
    if (gr.delta < 0 && im.in_obj) continue;
    if (im.box.y1 <= cut + 0.5) {
      il.push_back((int)k);
      items.push_back({im.box.y1, im.box.y0});
    } else if (im.box.y0 < cut && (im.box.y1 - im.box.y0) < 0.9 * (a.crop.y1 - a.crop.y0) && !(!b.box.empty() && b.box.inside(im.box, 0.5))) {
      warnings.push_back("Uma imagem atravessa a área que desceu e não foi movida.");
    }
  }
  for (size_t k = 0; k < a.annots.size(); ++k) {
    auto& an = a.annots[k];
    if (block >= 0 && an.subtype == "Link" && an.block == block) continue;
    if (an.subtype == "Popup") continue;
    if (an.rect.y1 > cut + 0.5 || !inside_x(an.rect)) continue;
    al.push_back((int)k);
    items.push_back({an.rect.y1, an.rect.y0});
  }
  // escada de deslocamentos
  std::sort(items.begin(), items.end(), [](const It& p, const It& q) { return p.top > q.top; });
  std::vector<It> iv;
  for (auto& it : items) {
    if (!iv.empty() && it.top >= iv.back().bottom - 0.01) {
      iv.back().bottom = std::min(iv.back().bottom, it.bottom);
      continue;
    }
    iv.push_back(it);
  }
  Shift sh;
  sh.x0 = zx0, sh.x1 = zx1, sh.cut = cut;
  sh.steps.push_back({cut, gr.delta});
  double cur = gr.delta, prev_bottom = std::min(cut, b.box.y0), lowest = 1e18, floor_y = a.crop.y0 + 2;
  double H = a.crop.y1 - a.crop.y0;
  bool up = gr.delta < 0;  // texto encolheu: o que vem logo abaixo sobe
  for (size_t i = 0; i < iv.size() && up; ++i) {
    // sobe só o trecho contínuo; um espaço grande (fim de seção, rodapé) para a subida
    if (prev_bottom - iv[i].top > 3 * gr.pitch) {
      sh.steps.push_back({iv[i].top, 0});
      break;
    }
    prev_bottom = std::min(prev_bottom, iv[i].bottom);
  }
  for (size_t i = 0; i < iv.size() && !up; ++i) {
    double gap = prev_bottom - iv[i].top;
    bool last = i + 1 == iv.size();
    if (iv[i].top < g_flow_floor) {  // rodapé do fluxo: fica
      sh.steps.push_back({iv[i].top, 0});
      cur = 0;
      break;
    }
    // rodapé (número de página…): bem embaixo e separado do corpo
    if (last && iv[i].top < a.crop.y0 + 0.12 * H && gap > 2 * gr.pitch && i > 0) {
      sh.steps.push_back({iv[i].top, 0});
      floor_y = iv[i].top + 1;
      cur = 0;
      break;
    }
    if (gap > 3 * gr.pitch && cur > 0) {
      double take = std::min(cur, gap - 1.5 * gr.pitch);
      if (take > 0) {
        cur -= take;
        sh.steps.push_back({iv[i].top, cur});
      }
    }
    if (cur > 0) lowest = std::min(lowest, iv[i].bottom - cur);
    prev_bottom = std::min(prev_bottom, iv[i].bottom);
  }
  // o parágrafo editado também precisa caber
  if (!up) lowest = std::min(lowest, b.box.y0 - gr.delta);
  plan.shift = sh;
  if (up) {
    // subir só se tudo o que sobe pode ser movido (senão nada sobe: fica o espaço)
    bool ok = true;
    for (int k : bl) {
      auto& o = a.blocks[(size_t)k];
      if (std::fabs(sh.at(o.box.y1)) > 0.25 && o.reason) ok = false;
    }
    for (int k : pl)
      if (std::fabs(sh.at(std::min(a.paths[(size_t)k].box.y1, cut))) > 0.05 && a.paths[(size_t)k].in_obj) ok = false;
    for (int k : il)
      if (std::fabs(sh.at(a.images[(size_t)k].box.y1)) > 0.05 && a.images[(size_t)k].in_obj) ok = false;
    if (!ok) {
      plan.shift = Shift{};
      return true;
    }
  }
  if (lowest < floor_y && !g_overflow_ok) {
    why = "O texto não cabe na página: reduza o texto ou o tamanho da fonte.";
    return false;
  }
  for (int k : bl) {
    auto& o = a.blocks[(size_t)k];
    double d = sh.at(o.box.y1);
    if (std::fabs(d) <= 0.25) continue;
    if (o.reason) {
      warnings.push_back("Um texto abaixo não pôde ser movido (" + std::string(o.reason) + ") e pode ficar sobreposto.");
      continue;
    }
    shifts.push_back({k, d});
  }
  bool obj_warned = false;
  auto obj_warn = [&]() {
    if (!obj_warned) warnings.push_back("Uma imagem ou desenho já editado abaixo não foi movido e pode ficar sobreposto: mova-o se precisar.");
    obj_warned = true;
  };
  for (int k : pl) {
    auto& p = a.paths[(size_t)k];
    double d = sh.at(std::min(p.box.y1, cut));
    if (std::fabs(d) <= 0.05) continue;
    if (p.in_obj) {
      obj_warn();
      continue;
    }
    plan.shift_paths.insert(p.paint_op);
    R nb = p.box;
    nb.y0 -= sh.at(p.box.y0);
    if (p.box.y1 <= cut) nb.y1 -= d;
    dirty.push_back(p.box);
    dirty.push_back(nb);
  }
  for (int k : il) {
    auto& im = a.images[(size_t)k];
    double d = sh.at(im.box.y1);
    if (std::fabs(d) <= 0.05) continue;
    if (im.in_obj) {
      obj_warn();
      continue;
    }
    plan.shift_images[im.op] = d;
    R nb = im.box;
    nb.y0 -= d, nb.y1 -= d;
    dirty.push_back(im.box);
    dirty.push_back(nb);
  }
  for (int k : al) {
    double d = sh.at(a.annots[(size_t)k].rect.y1);
    if (std::fabs(d) > 0.05) ashifts.push_back({k, d});
  }
  return true;
}

QH rect_array(const R& r) {
  return QH::parse("[" + num(r.x0) + " " + num(r.y0) + " " + num(r.x1) + " " + num(r.y1) + "]");
}

// QuadPoints na ordem usada pelo Acrobat: sup. esq., sup. dir., inf. esq., inf. dir.
QH quad_array(const std::vector<R>& qs) {
  std::string t = "[";
  for (auto& q : qs)
    t += num(q.x0) + " " + num(q.y1) + " " + num(q.x1) + " " + num(q.y1) + " " + num(q.x0) + " " + num(q.y0) + " " +
         num(q.x1) + " " + num(q.y0) + " ";
  return QH::parse(t + "]");
}

// Áreas ocupadas por cada link no texto diagramado (uma por linha).
std::map<std::string, std::vector<R>> link_segments(const Layout& L, const Spec& sp) {
  std::map<std::string, std::vector<R>> out;
  for (auto& l : L.lines) {
    std::string cur;
    R r;
    auto flush = [&]() {
      if (!cur.empty() && !r.empty()) out[cur].push_back(r);
      cur.clear();
      r = R{};
    };
    int vis_end = l.to;
    while (vis_end > l.from && (L.chars[(size_t)vis_end - 1].hard || is_space(L.chars[(size_t)vis_end - 1].u))) --vis_end;
    for (int k = l.from; k < vis_end; ++k) {
      auto& c = L.chars[(size_t)k];
      const std::string& key = sp.runs[(size_t)c.run].link;
      if (key != cur) flush(), cur = key;
      if (key.empty()) continue;
      // espaço no fim do trecho não entra (o próximo caractere decide)
      if (is_space(c.u) && (k + 1 >= vis_end || sp.runs[(size_t)L.chars[(size_t)k + 1].run].link != key)) continue;
      r.add(c.x, l.y + l.desc);
      r.add(c.x + c.adv, l.y + l.asc);
    }
    flush();
  }
  return out;
}

// Link novo (URI ou página do documento).
QH new_link(Session& s, int page, const std::string& target, const R& r) {
  QH d = QH::newDictionary();
  d.replaceKey("/Type", QH::newName("/Annot"));
  d.replaceKey("/Subtype", QH::newName("/Link"));
  d.replaceKey("/Rect", rect_array(r));
  d.replaceKey("/Border", QH::parse("[0 0 0]"));
  d.replaceKey("/F", QH::newInteger(4));
  d.replaceKey("/P", s.pages[(size_t)page]);
  if (target.rfind("U:", 0) == 0) {
    QH act = QH::newDictionary();
    act.replaceKey("/S", QH::newName("/URI"));
    act.replaceKey("/URI", QH::newString(target.substr(2)));
    d.replaceKey("/A", act);
  } else if (target.rfind("P:", 0) == 0) {
    int k = std::atoi(target.c_str() + 2);
    if (k < 0 || k >= (int)s.pages.size()) k = 0;
    QH dest = QH::newArray();
    dest.appendItem(s.pages[(size_t)k]);
    dest.appendItem(QH::newName("/Fit"));
    d.replaceKey("/Dest", dest);
  }
  return s.q.makeIndirectObject(d);
}

void apply_links(Session& s, const Analysis& a, int page, int block, const Layout& L, const Spec& sp,
                 const std::vector<std::pair<int, double>>& ashifts) {
  QH pg = s.pages[(size_t)page];
  if (a.blocks[(size_t)block].frame >= 0 && ashifts.empty()) return;  // texto girado: links ficam como estão
  auto segs = link_segments(L, sp);
  bool any_attached = false;
  for (auto& an : a.annots)
    if (an.subtype == "Link" && an.block == block) any_attached = true;
  bool any_new = false;
  for (auto& [k, v] : segs)
    if (k.rfind("a", 0) != 0) any_new = true;
  if (!any_attached && !any_new && ashifts.empty()) return;
  // anotações que descem
  std::map<int, double> down(ashifts.begin(), ashifts.end());
  for (auto& [k, d] : down) {
    auto an = a.annots[(size_t)k];
    R r = an.rect;
    r.y0 -= d, r.y1 -= d;
    an.obj.replaceKey("/Rect", rect_array(r));
    if (!an.quads.empty()) {
      std::vector<R> q = an.quads;
      for (auto& x : q) x.y0 -= d, x.y1 -= d;
      an.obj.replaceKey("/QuadPoints", quad_array(q));
    }
  }
  if (!any_attached && !any_new) return;
  QH old = pg.getKey("/Annots");
  QH arr = QH::newArray();
  std::vector<QH> extra;
  int n = old.isArray() ? old.getArrayNItems() : 0;
  std::map<int, int> by_idx;
  for (size_t k = 0; k < a.annots.size(); ++k) by_idx[a.annots[k].idx] = (int)k;
  for (int i = 0; i < n; ++i) {
    QH it = old.getArrayItem(i);
    auto f = by_idx.find(i);
    if (f == by_idx.end()) {
      arr.appendItem(it);
      continue;
    }
    auto an = a.annots[(size_t)f->second];
    if (!(an.subtype == "Link" && an.block == block)) {
      arr.appendItem(it);
      continue;
    }
    auto sg = segs.find("a" + std::to_string(f->second));
    if (sg == segs.end() || sg->second.empty()) continue;  // texto do link apagado
    auto& v = sg->second;
    an.obj.replaceKey("/Rect", rect_array(v[0]));
    if (an.obj.hasKey("/QuadPoints")) an.obj.replaceKey("/QuadPoints", quad_array({v[0]}));
    arr.appendItem(it);
    // demais linhas do link: cópias da mesma anotação
    for (size_t j = 1; j < v.size(); ++j) {
      QH c = an.obj.shallowCopy();
      for (const char* k : {"/StructParent", "/NM", "/Popup", "/IRT"})
        if (c.hasKey(k)) c.removeKey(k);
      c.replaceKey("/Rect", rect_array(v[j]));
      if (c.hasKey("/QuadPoints")) c.replaceKey("/QuadPoints", quad_array({v[j]}));
      extra.push_back(s.q.makeIndirectObject(c));
    }
  }
  for (auto& [key, v] : segs) {
    if (key.rfind("a", 0) == 0) continue;
    for (auto& r : v) extra.push_back(new_link(s, page, key, r));
  }
  for (auto& x : extra) arr.appendItem(x);
  pg.replaceKey("/Annots", arr);
}

// Especificação do próprio parágrafo (como o editor a monta): refazê-lo sem mudar nada.
std::string own_spec(const Analysis& a, const Block& blk, bool rewrap = false) {
  char b[256];
  std::snprintf(b, sizeof b, "A\t%s\t%.3f\t%.3f%s\n", kAlignName[blk.align], blk.size > 0 ? blk.pitch / blk.size : 1.2, blk.indent,
                rewrap ? "\t1" : "");
  std::string out = b;
  for (auto& r : block_runs(a, blk)) {
    auto& f = a.fonts[(size_t)r.font];
    bool known = false;
    uint32_t rgb = color_of(a.colors[(size_t)r.color], &known);
    std::snprintf(b, sizeof b, "\t%d\t%d\t%d\t%.2f\t%s\t", f.bold ? 1 : 0, f.italic ? 1 : 0, r.underline ? 1 : 0, r.size,
                  color_hex(rgb).c_str());
    out += "R\t" + esc(f.family) + b + esc((f.key.empty() ? f.res : f.key).substr(1)) + "\t" + esc(utf8(r.text)) + "\t" +
           (r.link >= 0 ? "a" + std::to_string(r.link) : std::string("-")) + "\t" + esc(f.basefont) + "\n";
  }
  return out;
}

// caixas de texto (edit_obj.inl)
std::vector<QH> res_objs(QH pg);
R tbox_fit(Session& s, int page, long long id, double text_h);
}  // namespace
}  // namespace fl::edit

// ------------------------------------------------------------------ API C

using namespace fl::edit;

struct FlEdit {
  Session s;
};

namespace {

std::string build_page_pdf(Session& s, int page) {
  refresh_all(s);
  QPDF out;
  out.emptyPDF();
  out.setSuppressWarnings(true);
  QPDFPageDocumentHelper(out).addPage(QPDFPageObjectHelper(s.pages[(size_t)page]), false);
  QPDFWriter w(out);
  w.setOutputMemory();
  w.setObjectStreamMode(qpdf_o_disable);
  w.setCompressStreams(false);
  w.setDecodeLevel(qpdf_dl_none);
  w.write();
  auto buf = w.getBufferSharedPointer();
  return std::string((const char*)buf->getBuffer(), buf->getSize());
}

uint8_t* copy_bytes(const std::string& s, size_t* len) {
  if (len) *len = s.size();
  auto* p = (uint8_t*)std::malloc(s.size() ? s.size() : 1);
  if (p && !s.empty()) std::memcpy(p, s.data(), s.size());
  return p;
}

// /Count coerente com os filhos (depois de sanitize_page_tree).
long long fix_counts(QH node, int depth) {
  if (!node.isDictionary() || depth > 64) return 0;
  QH type = node.getKey("/Type");
  QH kids = node.getKey("/Kids");
  if (!kids.isArray()) return 1;
  if (type.isName() && type.getName() == "/Page") return 1;
  long long n = 0;
  for (auto& k : kids.aitems()) n += fix_counts(k, depth + 1);
  if (numv(node.getKey("/Count"), -1) != (double)n) node.replaceKey("/Count", QH::newInteger(n));
  return n;
}

bool check_page(FlEdit* e, int32_t page) {
  if (!e || page < 0 || page >= (int32_t)e->s.pages.size()) {
    fl::set_error("Página inválida.");
    return false;
  }
  return true;
}

}  // namespace

extern "C" {

FlEdit* fl_edit_open(const char* path, const char* password) {
  if (!path) return nullptr;
  auto* e = new FlEdit;
  try {
    e->s.q.setSuppressWarnings(true);
    e->s.q.processFile(path, password && *password ? password : nullptr);
    fl::sanitize_page_tree(e->s.q);
    fix_counts(e->s.q.getRoot().getKey("/Pages"), 0);
    QPDFPageDocumentHelper dh(e->s.q);
    dh.pushInheritedAttributesToPage();
    for (auto& p : dh.getAllPages()) e->s.pages.push_back(p.getObjectHandle());
    QH root = e->s.q.getRoot();
    QH af = root.getKey("/AcroForm");
    if (af.isDictionary()) {
      if (((int)numv(af.getKey("/SigFlags"), 0) & 1) != 0) e->s.signed_doc = true;
      QH fields = af.getKey("/Fields");
      if (fields.isArray())
        for (auto& f : fields.aitems())
          if (f.isDictionary() && f.getKey("/FT").isName() && f.getKey("/FT").getName() == "/Sig" &&
              f.getKey("/V").isDictionary())
            e->s.signed_doc = true;
    }
  } catch (std::exception& ex) {
    fl::set_error(std::string("Não foi possível abrir o PDF para edição: ") + ex.what());
    delete e;
    return nullptr;
  }
  return e;
}

void fl_edit_close(FlEdit* e) { delete e; }

int32_t fl_edit_page_count(FlEdit* e) { return e ? (int32_t)e->s.pages.size() : 0; }

char* fl_edit_blocks(FlEdit* e, int32_t page) {
  if (!check_page(e, page)) return nullptr;
  try {
    auto a = analyze(e->s, page);
    Disp d;
    d.crop = a->crop;
    d.rot = a->rotate;
    std::string out;
    char b[256];
    std::snprintf(b, sizeof b, "P\t%.3f\t%.3f\t%d\t%d\t%d\t%s\n", d.W(), d.H(), d.rot, e->s.signed_doc ? 1 : 0,
                  a->forms ? 1 : 0, a->error.empty() ? "" : "erro");
    out += b;
    // tabelas: G k caixa linhas colunas xs ys (grade completa, inclusive células vazias)
    for (size_t k = 0; k < a->tables.size(); ++k) {
      auto& t = a->tables[k];
      std::snprintf(b, sizeof b, "G\t%zu\t", k);
      out += b + d.rect(t.box);
      std::snprintf(b, sizeof b, "\t%d\t%d\t", (int)std::max<size_t>(t.ys.size(), 1) - 1,
                    (int)std::max<size_t>(t.xs.size(), 1) - 1);
      out += b;
      // divisões da grade como fração da largura/altura (colunas; linhas de cima para baixo)
      auto fracs = [&](const std::vector<double>& v) {
        std::string r;
        double span = v.size() > 1 ? v.back() - v.front() : 0;
        for (size_t i = 0; i < v.size(); ++i) {
          std::snprintf(b, sizeof b, "%s%.4f", i ? "," : "", span != 0 ? (v[i] - v.front()) / span : 0.0);
          r += b;
        }
        return r;
      };
      out += fracs(t.xs) + "\t" + fracs(t.ys) + "\n";
    }
    for (size_t bi = 0; bi < a->blocks.size(); ++bi) {
      auto& blk = a->blocks[bi];
      std::snprintf(b, sizeof b, "B\t%zu\t", bi);
      out += b;
      out += d.rect(to_page(*a, blk.frame, blk.box));
      std::snprintf(b, sizeof b, "\t%d\t%s\t%s\t%.3f\t%.3f\t%d\n", blk.reason ? 0 : 1, blk.reason ? blk.reason : "",
                    kAlignName[blk.align], blk.size > 0 ? blk.pitch / blk.size : 1.2, blk.indent, blk.mark >= 0 ? 1 : 0);
      out += b;
      // disposição (para reconstruir o documento): X item-de-lista marcador x-marcador x-texto girado caixa
      // e uma linha Y por linha de texto: x0 x1 linha-de-base tamanho quebra-forçada (normalizados na página exibida)
      {
        double u = 0, v = 0, ut = 0;
        if (blk.frame < 0) {
          d.map(blk.mx, blk.first_base, u, v);
          d.map(blk.tx, blk.first_base, ut, v);
        }
        std::snprintf(b, sizeof b, "X\t%d\t", blk.mkind);
        out += b + esc(utf8(blk.mtext));
        std::snprintf(b, sizeof b, "\t%.5f\t%.5f\t%d\t%d\n", u, ut, blk.frame >= 0 ? 1 : 0, blk.tbox >= 0 ? 1 : 0);
        out += b;
        if (blk.frame < 0)
          for (size_t k = 0; k < blk.lines.size(); ++k) {
            auto& L = a->lines[(size_t)blk.lines[k]];
            double u0, v0, u1, v1;
            d.map(L.x0, L.y, u0, v0);
            d.map(L.x1, L.y, u1, v1);
            // caracteres da linha no texto do parágrafo e separador depois dela (como em block_runs)
            std::u32string lt = line_text(*a, L, nullptr);
            int sep = 0;
            if (k + 1 < blk.lines.size()) {
              char32_t last = lt.empty() ? 0 : lt.back();
              std::u32string nt = line_text(*a, a->lines[(size_t)blk.lines[k + 1]], nullptr);
              bool cjk = is_cjk(last) || (!nt.empty() && is_cjk(nt[0]));
              sep = (blk.hard[k] || (last != U'-' && last != 0xAD && last != U'/' && !cjk)) ? 1 : 0;
            }
            std::snprintf(b, sizeof b, "Y\t%.5f\t%.5f\t%.5f\t%.2f\t%d\t%zu\t%d\n", std::min(u0, u1), std::max(u0, u1),
                          (v0 + v1) / 2, L.size, k < blk.hard.size() && blk.hard[k] ? 1 : 0, lt.size(), sep);
            out += b;
          }
      }
      for (auto& r : block_runs(*a, blk)) {
        auto& f = a->fonts[(size_t)r.font];
        bool known = false;
        uint32_t rgb = color_of(a->colors[(size_t)r.color], &known);
        std::snprintf(b, sizeof b, "\t%d\t%d\t%d\t%.2f\t%s\t", f.bold ? 1 : 0, f.italic ? 1 : 0, r.underline ? 1 : 0,
                      r.size, color_hex(rgb).c_str());
        out += "R\t" + esc(f.family) + b + esc((f.key.empty() ? f.res : f.key).substr(1)) + "\t" + esc(utf8(r.text)) + "\t" +
               (r.link >= 0 ? "a" + std::to_string(r.link) : std::string("-")) + "\t" + esc(f.basefont) + "\n";
      }
      // célula de tabela do parágrafo: T tabela linha0 linha1 coluna0 coluna1 (inclusivos)
      if (blk.cell >= 0 && blk.cell < (int)a->cells.size()) {
        auto& c = a->cells[(size_t)blk.cell];
        std::snprintf(b, sizeof b, "T\t%d\t%d\t%d\t%d\t%d\n", c.table, c.r0, c.r1, c.c0, c.c1);
        out += b;
      }
    }
    for (size_t k = 0; k < a->annots.size(); ++k) {
      auto& an = a->annots[k];
      std::snprintf(b, sizeof b, "A\t%zu\t", k);
      out += b + d.rect(an.rect) + "\t" + esc(an.subtype) + "\t" + esc(an.target) + "\t" + std::to_string(an.block) + "\n";
    }
    // campos de formulário: F k tipo nome valor opções(\x1f) valor-ligado
    QPDFAcroFormDocumentHelper afdh(e->s.q);
    if (afdh.hasAcroForm())
      for (size_t k = 0; k < a->annots.size(); ++k) {
        auto& an = a->annots[k];
        if (an.subtype != "Widget") continue;
        QPDFAnnotationObjectHelper ah(an.obj);
        QPDFFormFieldObjectHelper ff = afdh.getFieldForAnnotation(ah);
        if (ff.isNull()) continue;
        std::string type = ff.isText() ? "text" : ff.isCheckbox() ? "check" : ff.isRadioButton() ? "radio"
                           : ff.isChoice() ? "choice" : ff.getFieldType() == "/Sig" ? "sig" : "button";
        std::string val = ff.getValueAsString(), opts, on;
        if (ff.isChoice())
          for (auto& o : ff.getChoices()) opts += (opts.empty() ? "" : "\x1f") + o;
        if (ff.isCheckbox() || ff.isRadioButton()) {
          QH ap = an.obj.getKey("/AP");
          QH n = ap.isDictionary() ? ap.getKey("/N") : QH();
          if (n.isDictionary())
            for (auto& key : n.getKeys())
              if (key != "/Off") on = key.substr(1);
          QH as = an.obj.getKey("/AS");
          val = as.isName() ? as.getName().substr(1) : val;
        }
        int ro = (ff.getFlags() & 1) ? 1 : 0;
        std::snprintf(b, sizeof b, "F\t%zu\t", k);
        out += b + type + "\t" + esc(ff.getFullyQualifiedName()) + "\t" + esc(val) + "\t" + esc(opts) + "\t" + esc(on) +
               "\t" + std::to_string(ro) + "\n";
      }
    return fl::dup_cstr(out);
  } catch (std::exception& ex) {
    fl::set_error(std::string("Falha ao analisar a página: ") + ex.what());
    return nullptr;
  }
}

char* flow_apply(FlEdit* e, int32_t page, int32_t block, const char* spec_text, uint8_t** pdf, size_t* pdf_len);
int32_t fl_edit_flow_available(FlEdit* e);
thread_local bool g_in_flow = false;

char* fl_edit_apply(FlEdit* e, int32_t page, int32_t block, const char* spec_text, int32_t commit, uint8_t** pdf,
                    size_t* pdf_len) {
  if (pdf) *pdf = nullptr;
  if (pdf_len) *pdf_len = 0;
  if (!check_page(e, page) || !spec_text) return nullptr;
  Session& s = e->s;
  if (s.flow && !g_in_flow && fl_edit_flow_available(e)) {
    if (commit) {
      g_in_flow = true;
      char* r = flow_apply(e, page, block, spec_text, pdf, pdf_len);
      g_in_flow = false;
      return r;
    }
    // prévia: pode passar do fim da página (ao aplicar, vai para a seguinte)
    g_in_flow = true;
    g_overflow_ok = true;
    char* r = fl_edit_apply(e, page, block, spec_text, commit, pdf, pdf_len);
    g_overflow_ok = false;
    g_in_flow = false;
    return r;
  }
  try {
    auto a = analyze(s, page);
    if (block < 0 || block >= (int32_t)a->blocks.size()) {
      fl::set_error("Parágrafo inválido.");
      return nullptr;
    }
    const Block& b = a->blocks[(size_t)block];
    if (b.reason) {
      fl::set_error(std::string("Este texto não pode ser editado (") + b.reason + ").");
      return nullptr;
    }
    Spec sp;
    std::string err;
    if (!parse_spec(spec_text, sp, err)) {
      fl::set_error(err);
      return nullptr;
    }
    // item de lista com Enter: cada parágrafo novo vira um item novo
    std::vector<Spec> items;
    if (b.mkind > 0) {
      Spec cur = sp;
      cur.runs.clear();
      for (auto& r : sp.runs) {
        size_t st = 0;
        for (size_t i = 0; i <= r.text.size(); ++i) {
          if (i < r.text.size() && r.text[i] != U'\n') continue;
          SpecRun piece = r;
          piece.text = r.text.substr(st, i - st);
          if (!piece.text.empty()) cur.runs.push_back(piece);
          if (i < r.text.size()) {
            if (cur.runs.empty()) {
              SpecRun e = r;
              e.text.clear();
              cur.runs.push_back(e);
            }
            items.push_back(cur);
            cur.runs.clear();
          }
          st = i + 1;
        }
      }
      if (cur.runs.empty()) {
        SpecRun e = sp.runs.back();
        e.text.clear();
        cur.runs.push_back(e);
      }
      items.push_back(cur);
      sp = items.front();
    }
    Layout L;
    if (!do_layout(s, *a, page, b, sp, L, err)) {
      fl::set_error(err);
      return nullptr;
    }
    std::vector<std::string> warnings = L.warnings;
    Plan plan;
    remove_block(*a, b, plan);
    std::vector<int> hard;
    for (size_t i = 0; i + 1 < L.lines.size(); ++i)
      if (L.lines[i].hard) hard.push_back((int)i);
    R newbox = L.box;
    if (newbox.empty()) newbox = R{b.x0, b.first_base, b.x0 + 1, b.first_base + 1};
    std::string dict = block_dict(sp.align, sp.lh, sp.indent, b.x0, b.x1, hard);
    if (L.nat > 0) dict = dict.substr(0, dict.size() - 2) + "/Y0 " + num(L.nat) + " >>";
    // itens novos abaixo do editado
    struct Extra {
      Block blk;
      std::string content, dict;
      R box;
    };
    std::vector<Extra> extras;
    {
      double y = L.lines.empty() ? b.first_base : L.lines.back().y;
      double ls = L.lines.empty() ? b.size : L.lines.back().size;
      for (size_t i = 1; i < items.size(); ++i) {
        Extra ex;
        ex.blk = b;
        ex.blk.lines.clear();
        ex.blk.mark = -1;
        ex.blk.indent = 0;
        ex.blk.first_base = y - sp.lh * ls;
        // largura: a margem direita do texto na mesma coluna
        for (auto& o : a->blocks)
          if (!o.reason && o.cell == b.cell && o.box.x0 < b.x1 && o.box.x1 > b.mx && std::fabs(o.box.y1 - b.box.y1) < 40 * b.size)
            ex.blk.x1 = std::max(ex.blk.x1, o.x1);
        Layout li;
        if (!do_layout(s, *a, page, ex.blk, items[i], li, err)) {
          fl::set_error(err);
          return nullptr;
        }
        L.used.insert(li.used.begin(), li.used.end());
        R mb;
        ex.blk.lines = b.lines;  // o marcador vem da 1ª linha do item original
        std::string mk = list_marker(s, *a, page, ex.blk, (int)i, ex.blk.first_base, L.used, mb);
        ex.blk.lines.clear();
        ex.content = mk + li.content;
        ex.box = li.box;
        if (!mb.empty()) ex.box.add(mb.x0, mb.y0), ex.box.add(mb.x1, mb.y1);
        std::vector<int> h2;
        for (size_t k = 0; k + 1 < li.lines.size(); ++k)
          if (li.lines[k].hard) h2.push_back((int)k);
        ex.dict = block_dict(items[i].align, items[i].lh, 0, b.x0, b.x1, h2);
        if (!ex.box.empty()) newbox.add(ex.box.x0, ex.box.y0), newbox.add(ex.box.x1, ex.box.y1);
        if (!li.lines.empty()) y = li.lines.back().y, ls = li.lines.back().size;
        else y = ex.blk.first_base;
        extras.push_back(std::move(ex));
      }
    }
    // renumera os itens seguintes da mesma lista numerada
    std::map<int, int> renum;
    if (b.mkind == 2 && !extras.empty()) {
      std::vector<int> below;
      for (size_t k = 0; k < a->blocks.size(); ++k)
        if ((int)k != block && a->blocks[k].box.y1 < b.box.y0 + 1 && a->blocks[k].cell == b.cell) below.push_back((int)k);
      std::sort(below.begin(), below.end(), [&](int p, int q) { return a->blocks[(size_t)p].box.y1 > a->blocks[(size_t)q].box.y1; });
      double last = b.box.y0;
      for (int k : below) {
        auto& o = a->blocks[(size_t)k];
        if (o.box.x1 < b.mx || o.box.x0 > b.x1) continue;  // outra coluna
        if (last - o.box.y1 > 3 * std::max(b.pitch, b.size)) break;
        if (o.mkind == 2 && std::fabs(o.mx - b.mx) < 1.0) {
          renum[k] = (int)extras.size();
        } else if (o.box.x0 < b.mx - 0.5 * b.size || (o.mkind > 0 && std::fabs(o.mx - b.mx) < 1.0)) {
          break;  // fim da lista
        }
        last = o.box.y0;
      }
    }
    std::vector<R> dirty{b.box, newbox};
    // o que está abaixo (mesma coluna) desce quando o texto cresceu
    Grow gr = grow_of(*a, (int)block, newbox);
    std::vector<std::pair<int, double>> shifts;   // parágrafos
    std::vector<std::pair<int, double>> ashifts;  // anotações (índice em a->annots)
    // sobe só quando o parágrafo perdeu de verdade espaço (meia linha ou mais) e não está numa tabela
    bool up_ok = gr.delta < -0.5 * gr.pitch && b.cell < 0;
    if ((gr.delta > 0.5 || up_ok) && b.tbox < 0) {  // caixa de texto: a caixa cresce, nada desce
      std::string why;
      if (!plan_shift(*a, (int)block, gr, plan, shifts, ashifts, warnings, dirty, why)) {
        if (commit) {
          fl::set_error(why);
          return nullptr;
        }
        warnings.push_back(why);
      }
    }
    for (auto& [k, sh] : shifts) {
      auto& o = a->blocks[(size_t)k];
      remove_block(*a, o, plan);
      R nb = o.box;
      nb.y0 -= sh, nb.y1 -= sh;
      std::vector<int> oh;
      for (size_t i = 0; i < o.hard.size(); ++i)
        if (o.hard[i]) oh.push_back((int)i);
      std::string od = block_dict(o.align, o.size > 0 ? o.pitch / o.size : 1.2, o.indent, o.x0, o.x1, oh);
      if (o.nat > 0) od = od.substr(0, od.size() - 2) + "/Y0 " + num(o.nat - sh) + " >>";
      auto rn = renum.find(k);
      if (rn != renum.end()) {
        R mb;
        std::string mk = list_marker(s, *a, page, o, rn->second, o.first_base - sh, L.used, mb);
        place(*a, o, mk + shifted_content(*a, o, -sh, true), od, nb, plan);
        renum.erase(rn);
      } else {
        place(*a, o, shifted_content(*a, o, -sh), od, nb, plan);
      }
      dirty.push_back(o.box);
      dirty.push_back(nb);
    }
    for (auto& [k, by] : renum) {  // renumerados que não desceram
      auto& o = a->blocks[(size_t)k];
      remove_block(*a, o, plan);
      std::vector<int> oh;
      for (size_t i = 0; i < o.hard.size(); ++i)
        if (o.hard[i]) oh.push_back((int)i);
      std::string od = block_dict(o.align, o.size > 0 ? o.pitch / o.size : 1.2, o.indent, o.x0, o.x1, oh);
      if (o.nat > 0) od = od.substr(0, od.size() - 2) + "/Y0 " + num(o.nat) + " >>";
      R mb;
      std::string mk = list_marker(s, *a, page, o, by, o.first_base, L.used, mb);
      place(*a, o, mk + shifted_content(*a, o, 0, true), od, o.box, plan);
      dirty.push_back(o.box);
    }
    place(*a, b, marker_content(*a, b) + L.content, dict, L.box.empty() ? newbox : L.box, plan);
    for (auto& ex : extras) place(*a, b, ex.content, ex.dict, ex.box, plan);

    // anotações: links do parágrafo seguem o texto; as de baixo descem
    QH pg = s.pages[(size_t)page];
    std::vector<QH> touched;
    for (auto& an : a->annots)
      if (an.subtype == "Link" && an.block == block) touched.push_back(an.obj);
    for (auto& [k, sh] : ashifts) touched.push_back(a->annots[(size_t)k].obj);
    int form = b.frame >= 0 ? a->fform[(size_t)b.frame] : -1;
    if (form >= 0) touched.push_back(pg);  // /Resources da página muda
    if (b.tbox >= 0)
      for (QH r : res_objs(pg)) touched.push_back(r);  // a caixa é gravada de novo
    Snap before = capture(pg, page, touched);
    apply_links(s, *a, page, (int)block, L, sp, ashifts);
    if (form >= 0) {
      // texto num formulário: reescreve uma cópia do XObject só para esta página
      auto& fu = a->form_uses[(size_t)form];
      int uses = 0;
      for (auto& o : a->form_uses) uses += o.name == fu.name;
      if (uses > 1) warnings.push_back("Este texto faz parte de um elemento repetido na página; todas as cópias mudam.");
      QH holder = form_holder(pg, fu.x);
      Analysis fan;  // fontes do formulário (a reescrita precisa delas)
      {
        Walker wa(s, holder, fan, nullptr);
        wa.set_frame(fu.ctm);
        fu.x.parseAsContents(&wa);
      }
      Analysis fscratch;
      fscratch.fonts = fan.fonts;
      fscratch.font_by_res = fan.font_by_res;
      Walker w(s, holder, fscratch, &plan);
      fu.x.parseAsContents(&w);
      std::string fc = w.result();
      if (!plan.append.empty()) fc = "q\n" + fc + "\nQ\n" + plan.append;
      QH nx = s.q.newStream();
      nx.replaceStreamData(fc, QH::newNull(), QH::newNull());
      QH od = fu.x.getDict(), nd = nx.getDict();
      for (auto& k : od.getKeys())
        if (k != "/Length" && k != "/Filter" && k != "/DecodeParms") nd.replaceKey(k, od.getKey(k));
      // recursos do formulário (cópia) com as fontes novas
      QH pres = pg.getKey("/Resources");
      QH fres = od.getKey("/Resources").isDictionary() ? od.getKey("/Resources").shallowCopy()
                                                        : (pres.isDictionary() ? pres.shallowCopy() : QH::newDictionary());
      QH ff = fres.getKey("/Font").isDictionary() ? fres.getKey("/Font").shallowCopy() : QH::newDictionary();
      refresh_all(s);
      for (NewFont* nf : L.used) {
        std::string rn = res_name(s, nf, page);
        QH cur = ff.getKey(rn);
        if (cur && !cur.isNull() && !(cur.isIndirect() && cur.getObjGen() == nf->type0.getObjGen())) {
          restore(pg, before);
          fl::set_error("Conflito de nome de fonte no formulário.");
          return nullptr;
        }
        ff.replaceKey(rn, nf->type0);
      }
      fres.replaceKey("/Font", ff);
      nd.replaceKey("/Resources", fres);
      // a página passa a usar a cópia
      QH pres2 = pres.isDictionary() ? pres.shallowCopy() : QH::newDictionary();
      QH xo = pres2.getKey("/XObject").isDictionary() ? pres2.getKey("/XObject").shallowCopy() : QH::newDictionary();
      xo.replaceKey(fu.name, nx);
      pres2.replaceKey("/XObject", xo);
      pg.replaceKey("/Resources", pres2);
    } else {
    // reescreve o conteúdo
    Analysis scratch = Analysis();
    scratch.fonts = a->fonts;
    scratch.font_by_res = a->font_by_res;
    Walker w(s, pg, scratch, &plan);
    QPDFPageObjectHelper(pg).parseContents(&w);
    std::string content = w.result();
    if (!plan.append.empty()) content = "q\n" + content + "\nQ\n" + plan.append;
    // fontes novas nos recursos da página
    QH res = pg.getKey("/Resources");
    if (!res.isDictionary()) {
      res = QH::newDictionary();
      pg.replaceKey("/Resources", res);
    }
    QH fonts = res.getKey("/Font");
    if (!fonts.isDictionary()) {
      fonts = QH::newDictionary();
      res.replaceKey("/Font", fonts);
    }
    refresh_all(s);
    for (NewFont* nf : L.used) {
      std::string rn = res_name(s, nf, page);
      QH cur = fonts.getKey(rn);
      if (cur && !cur.isNull() && !(cur.isIndirect() && cur.getObjGen() == nf->type0.getObjGen())) {
        restore(pg, before);
        fl::set_error("Conflito de nome de fonte na página.");
        return nullptr;
      }
      fonts.replaceKey(rn, nf->type0);
    }
    QH ns = s.q.newStream();
    ns.replaceStreamData(content, QH::newNull(), QH::newNull());
    pg.replaceKey("/Contents", ns);
    }
    auto old_analysis = a;
    s.cache.erase(page);
    if (b.tbox >= 0) {
      // altura da caixa: o texto (sistema local da caixa, y para baixo a partir do topo)
      const auto& cm = b.frame >= 0 ? a->fctx[(size_t)b.frame] : a->ctx;
      auto it = cm.find(b.anchor);
      M inv;
      if (it != cm.end() && it->second.ctm.invert(inv)) {
        R lb = transform(newbox, inv);
        const Mark& mk = a->marks.at(b.mark);
        double th = -lb.y0 + mk.tbpad / 2;
        R fb = tbox_fit(s, page, b.tbox, th);
        if (!fb.empty()) dirty.push_back(fb);
      }
    }

    // resposta
    Disp d;
    d.crop = a->crop;
    d.rot = a->rotate;
    auto pgb = [&](const R& r) { return to_page(*a, b.frame, r); };
    std::string out = "K\t" + d.rect(pgb(newbox)) + "\n";
    char buf[64];
    for (size_t i = 0; i < L.chars.size(); ++i) {
      auto& c = L.chars[i];
      auto& l = L.lines[(size_t)c.line];
      double x1 = c.x + c.adv;
      if (c.hard) x1 = c.x;
      R box{c.x, l.y + l.desc, std::max(x1, c.x), l.y + l.asc};
      std::snprintf(buf, sizeof buf, "C\t%zu\t%d\t", i, c.line);
      out += buf + d.rect(pgb(box)) + "\n";
    }
    for (size_t i = 0; i < L.lines.size(); ++i) {
      auto& l = L.lines[i];
      R box{l.x, l.y + l.desc, l.x + std::max(l.width, 0.1), l.y + l.asc};
      std::snprintf(buf, sizeof buf, "L\t%zu\t%d\t%d\t", i, l.from, l.to);
      out += buf + d.rect(pgb(box)) + "\n";
    }
    for (auto& r : dirty) out += "D\t" + d.rect(b.frame >= 0 ? pgb(r) : r) + "\n";
    std::set<std::string> seen;
    for (auto& wmsg : warnings)
      if (seen.insert(wmsg).second) out += "W\t" + esc(wmsg) + "\n";
    if (!commit) {
      std::string bytes = build_page_pdf(s, page);
      restore(pg, before);
      s.cache[page] = old_analysis;
      if (pdf) *pdf = copy_bytes(bytes, pdf_len);
    } else {
      s.undo.push_back(before);
      s.redo.clear();
      if (pdf) *pdf = copy_bytes(build_page_pdf(s, page), pdf_len);
    }
    return fl::dup_cstr(out);
  } catch (std::exception& ex) {
    fl::set_error(std::string("Falha ao editar: ") + ex.what());
    return nullptr;
  }
}

namespace {
int swap_one(Session& s, const Snap& sn, std::vector<Snap>& to) {
  if (sn.kind == 1) {  // página criada pelo fluxo: sai do documento
    QH pg = s.pages[(size_t)sn.page];
    QPDFPageDocumentHelper(s.q).removePage(QPDFPageObjectHelper(pg));
    s.pages.erase(s.pages.begin() + sn.page);
    s.cache.clear();
    Snap r;
    r.kind = 2, r.page = sn.page, r.pageobj = pg, r.group = sn.group;
    to.push_back(r);
    s.flow_events += "X\t" + std::to_string(sn.page) + "\n";
    return sn.page;
  }
  if (sn.kind == 2) {  // volta a página removida
    QPDFPageDocumentHelper dh(s.q);
    if (sn.page < (int)s.pages.size())
      dh.addPageAt(QPDFPageObjectHelper(sn.pageobj), true, QPDFPageObjectHelper(s.pages[(size_t)sn.page]));
    else
      dh.addPage(QPDFPageObjectHelper(sn.pageobj), false);
    s.pages = s.q.getAllPages();
    s.cache.clear();
    Snap r;
    r.kind = 1, r.page = sn.page, r.group = sn.group;
    to.push_back(r);
    s.flow_events += "N\t" + std::to_string(sn.page) + "\n";
    return sn.page;
  }
  QH pg = s.pages[(size_t)sn.page];
  std::vector<QH> objs;
  for (auto& d : sn.dicts) objs.push_back(d.first);
  Snap c = capture(pg, sn.page, objs);
  c.group = sn.group;
  to.push_back(c);
  restore(pg, sn);
  s.cache.erase(sn.page);
  if (sn.group) s.flow_events += "P\t" + std::to_string(sn.page) + "\n";
  return sn.page;
}

int swap_snap(Session& s, std::vector<Snap>& from, std::vector<Snap>& to) {
  if (from.empty()) return -1;
  int g = from.back().group, page = -1;
  do {
    Snap sn = from.back();
    from.pop_back();
    int p = swap_one(s, sn, to);
    if (sn.kind == 0) page = p;
  } while (g != 0 && !from.empty() && from.back().group == g);
  return page;
}
}  // namespace

namespace {
// Unicode -> byte WinAnsi (-1 se não existe).
int win_ansi(char32_t c) {
  if ((c >= 0x20 && c <= 0x7E) || (c >= 0xA0 && c <= 0xFF)) return (int)c;
  static const std::pair<char32_t, int> T[] = {
      {0x20AC, 0x80}, {0x201A, 0x82}, {0x0192, 0x83}, {0x201E, 0x84}, {0x2026, 0x85}, {0x2020, 0x86}, {0x2021, 0x87},
      {0x02C6, 0x88}, {0x2030, 0x89}, {0x0160, 0x8A}, {0x2039, 0x8B}, {0x0152, 0x8C}, {0x017D, 0x8E}, {0x2018, 0x91},
      {0x2019, 0x92}, {0x201C, 0x93}, {0x201D, 0x94}, {0x2022, 0x95}, {0x2013, 0x96}, {0x2014, 0x97}, {0x02DC, 0x98},
      {0x2122, 0x99}, {0x0161, 0x9A}, {0x203A, 0x9B}, {0x0153, 0x9C}, {0x017E, 0x9E}, {0x0178, 0x9F}};
  for (auto& [u, b] : T)
    if (u == c) return b;
  return -1;
}

// Aparência de um campo de texto/lista com Helvetica WinAnsi (o gerador do qpdf
// troca acentos por "?"). Devolve false se o texto tem caracteres fora do WinAnsi.
bool text_appearance(QPDF& q, QH widget, QH field, QH acroform, const std::string& utf8) {
  std::u32string u = utf32(utf8);
  std::string bytes;
  for (char32_t c : u) {
    if (c == U'\n' || c == U'\r') {
      bytes += '\n';
      continue;
    }
    int b = win_ansi(c);
    if (b < 0) return false;
    bytes += (char)b;
  }
  auto inh = [&](const char* k) {
    for (QH f = field; f.isDictionary(); f = f.getKey("/Parent"))
      if (f.hasKey(k)) return f.getKey(k);
    return acroform.isDictionary() ? acroform.getKey(k) : QH::newNull();
  };
  R r;
  QH ra = widget.getKey("/Rect");
  if (!ra.isArray() || ra.getArrayNItems() != 4) return false;
  r.add(numv(ra.getArrayItem(0)), numv(ra.getArrayItem(1)));
  r.add(numv(ra.getArrayItem(2)), numv(ra.getArrayItem(3)));
  double w = r.x1 - r.x0, h = r.y1 - r.y0;
  std::string da = inh("/DA").isString() ? inh("/DA").getUTF8Value() : "0 g /Helv 0 Tf";
  double size = 0;
  std::string color = "0 g";
  {
    std::vector<std::string> t;
    std::istringstream is(da);
    for (std::string x; is >> x;) t.push_back(x);
    for (size_t i = 0; i < t.size(); ++i) {
      if (t[i] == "Tf" && i >= 1) size = std::atof(t[i - 1].c_str());
      if ((t[i] == "g" && i >= 1) || (t[i] == "rg" && i >= 3) || (t[i] == "k" && i >= 4)) {
        size_t n = t[i] == "g" ? 1 : t[i] == "rg" ? 3 : 4;
        color.clear();
        for (size_t k = i - n; k <= i; ++k) color += t[k] + (k < i ? " " : "");
      }
    }
  }
  int ff = inh("/Ff").isInteger() ? (int)inh("/Ff").getIntValue() : 0;
  bool multi = (ff & (1 << 12)) != 0;
  int qa = inh("/Q").isInteger() ? (int)inh("/Q").getIntValue() : 0;
  auto width = [&](const std::string& s, double sz) {
    double x = 0;
    for (unsigned char c : s) {
      int gi = fl::base14::kEncodings[1][c];
      x += gi == 0xFFFF ? 500 : fl::base14::kWidths[0][gi];
    }
    return x * sz / 1000;
  };
  const double pad = 2;
  if (size <= 0) size = multi ? 10 : std::clamp((h - 2 * pad) * 0.72, 4.0, 12.0);
  if (!multi)
    while (size > 4 && width(bytes, size) > w - 2 * pad) size -= 0.5;
  // linhas
  std::vector<std::string> lines;
  if (multi) {
    std::string cur, word;
    auto flush_word = [&]() {
      std::string t = cur.empty() ? word : cur + " " + word;
      if (!cur.empty() && width(t, size) > w - 2 * pad) {
        lines.push_back(cur);
        cur = word;
      } else {
        cur = t;
      }
      word.clear();
    };
    for (char c : bytes) {
      if (c == ' ') flush_word();
      else if (c == '\n') flush_word(), lines.push_back(cur), cur.clear();
      else word += c;
    }
    flush_word();
    lines.push_back(cur);
  } else {
    for (auto& c : bytes)
      if (c == '\n') c = ' ';
    lines.push_back(bytes);
  }
  auto lit = [](const std::string& s) {
    std::string o = "(";
    for (unsigned char c : s) {
      if (c == '(' || c == ')' || c == '\\') o += '\\';
      o += (char)c;
    }
    return o + ")";
  };
  // fundo e borda do campo (/MK), como o visualizador desenharia
  std::string deco;
  QH mk = widget.getKey("/MK");
  auto col = [&](QH arr, bool stroke) -> std::string {
    if (!arr.isArray() || arr.getArrayNItems() == 0) return "";
    std::string o;
    for (auto& it : arr.aitems()) o += num(numv(it)) + " ";
    int n = arr.getArrayNItems();
    const char* op = n == 1 ? (stroke ? "G" : "g") : n == 3 ? (stroke ? "RG" : "rg") : (stroke ? "K" : "k");
    return o + op;
  };
  if (mk.isDictionary()) {
    std::string bg = col(mk.getKey("/BG"), false), bc = col(mk.getKey("/BC"), true);
    double bw = 1;
    QH bs = widget.getKey("/BS");
    if (bs.isDictionary() && bs.getKey("/W").isNumber()) bw = numv(bs.getKey("/W"));
    if (!bg.empty()) deco += bg + "\n0 0 " + num(w) + " " + num(h) + " re f\n";
    if (!bc.empty() && bw > 0)
      deco += bc + "\n" + num(bw) + " w\n" + num(bw / 2) + " " + num(bw / 2) + " " + num(w - bw) + " " + num(h - bw) + " re S\n";
  }
  std::string cs = deco + "/Tx BMC\nq\n" + num(1) + " " + num(1) + " " + num(std::max(0.0, w - 2)) + " " + num(std::max(0.0, h - 2)) +
                   " re W n\nBT\n/FlHv " + num(size) + " Tf\n" + color + "\n";
  double lead = size * 1.15;
  double y = multi ? h - pad - 0.718 * size : (h - 0.925 * size) / 2 + 0.207 * size;
  for (auto& l : lines) {
    double lw = width(l, size);
    double x = qa == 1 ? (w - lw) / 2 : qa == 2 ? w - pad - lw : pad;
    cs += "1 0 0 1 " + num(x) + " " + num(y) + " Tm " + lit(l) + " Tj\n";
    y -= lead;
  }
  cs += "ET\nQ\nEMC\n";
  QH font = QH::parse("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>");
  QH res = QH::newDictionary();
  QH fd = QH::newDictionary();
  fd.replaceKey("/FlHv", q.makeIndirectObject(font));
  res.replaceKey("/Font", fd);
  QH st = q.newStream();
  st.replaceStreamData(cs, QH::newNull(), QH::newNull());
  QH sd = st.getDict();
  sd.replaceKey("/Type", QH::newName("/XObject"));
  sd.replaceKey("/Subtype", QH::newName("/Form"));
  sd.replaceKey("/BBox", QH::parse("[0 0 " + num(w) + " " + num(h) + "]"));
  sd.replaceKey("/Resources", res);
  QH ap = QH::newDictionary();
  ap.replaceKey("/N", st);
  widget.replaceKey("/AP", ap);
  return true;
}
}  // namespace

int32_t fl_edit_set_field(FlEdit* e, int32_t page, int32_t annot, const char* value) {
  if (!check_page(e, page) || !value) return 0;
  Session& s = e->s;
  try {
    auto a = analyze(s, page);
    if (annot < 0 || annot >= (int32_t)a->annots.size() || a->annots[(size_t)annot].subtype != "Widget") {
      fl::set_error("Campo inválido.");
      return 0;
    }
    QH pg = s.pages[(size_t)page];
    QPDFAcroFormDocumentHelper afdh(s.q);
    QPDFAnnotationObjectHelper ah(a->annots[(size_t)annot].obj);
    QPDFFormFieldObjectHelper ff = afdh.getFieldForAnnotation(ah);
    if (ff.isNull()) {
      fl::set_error("Este campo não pertence ao formulário do documento.");
      return 0;
    }
    if (ff.getFlags() & 1) {
      fl::set_error("Este campo é somente leitura.");
      return 0;
    }
    std::vector<QH> objs{ff.getObjectHandle(), s.q.getRoot().getKey("/AcroForm")};
    std::vector<QPDFAnnotationObjectHelper> widgets;
    for (auto& w : afdh.getWidgetAnnotationsForPage(QPDFPageObjectHelper(pg)))
      if (afdh.getFieldForAnnotation(w).getObjectHandle().getObjGen() == ff.getObjectHandle().getObjGen())
        widgets.push_back(w);
    for (auto& w : widgets) objs.push_back(w.getObjectHandle());
    Snap before = capture(pg, page, objs);
    std::string v = value;
    if (ff.isCheckbox()) {
      bool on = !(v.empty() || v == "0" || v == "Off" || v == "false");
      std::string onn = "/Yes";
      QH ap = a->annots[(size_t)annot].obj.getKey("/AP");
      QH n = ap.isDictionary() ? ap.getKey("/N") : QH();
      if (n.isDictionary())
        for (auto& key : n.getKeys())
          if (key != "/Off") onn = key;
      ff.setV(QH::newName(on ? onn : "/Off"));
    } else if (ff.isRadioButton()) {
      ff.setV(QH::newName("/" + (v.empty() ? std::string("Off") : v)));
    } else if (ff.isText() || ff.isChoice()) {
      ff.setV(v, false);
      QH af = s.q.getRoot().getKey("/AcroForm");
      for (auto& w : widgets)
        if (!text_appearance(s.q, w.getObjectHandle(), ff.getObjectHandle(), af, v)) ff.generateAppearance(w);
    } else {
      fl::set_error("Este tipo de campo não pode ser preenchido aqui.");
      return 0;
    }
    s.undo.push_back(before);
    s.redo.clear();
    s.cache.erase(page);
    return 1;
  } catch (std::exception& ex) {
    fl::set_error(std::string("Falha ao preencher o campo: ") + ex.what());
    return 0;
  }
}

int32_t fl_edit_undo(FlEdit* e) { return e ? swap_snap(e->s, e->s.undo, e->s.redo) : -1; }

int32_t fl_edit_redo(FlEdit* e) { return e ? swap_snap(e->s, e->s.redo, e->s.undo) : -1; }

// passos para desfazer/refazer (um grupo do fluxo conta como um passo)
static int32_t count_steps(const std::vector<Snap>& v) {
  int32_t n = 0;
  for (size_t i = 0; i < v.size(); ++i)
    if (v[i].group == 0 || i == 0 || v[i - 1].group != v[i].group) ++n;
  return n;
}

int32_t fl_edit_history(FlEdit* e, int32_t* redo) {
  if (redo) *redo = e ? count_steps(e->s.redo) : 0;
  return e ? count_steps(e->s.undo) : 0;
}

uint8_t* fl_edit_page_pdf(FlEdit* e, int32_t page, size_t* len) {
  if (len) *len = 0;
  if (!check_page(e, page)) return nullptr;
  try {
    return copy_bytes(build_page_pdf(e->s, page), len);
  } catch (std::exception& ex) {
    fl::set_error(std::string("Falha ao gerar a página: ") + ex.what());
    return nullptr;
  }
}

int32_t fl_edit_save(FlEdit* e, const char* path) {
  if (!e || !path) return 0;
  try {
    refresh_all(e->s);
    QPDFWriter w(e->s.q, path);
    w.setObjectStreamMode(qpdf_o_preserve);
    w.setDecodeLevel(qpdf_dl_none);
    w.setCompressStreams(true);
    w.write();
    return 1;
  } catch (std::exception& ex) {
    fl::set_error(std::string("Falha ao salvar: ") + ex.what());
    return 0;
  }
}

char* fl_edit_font_families(void) {
  std::set<std::string> fams;
  for (auto& f : font_index())
    if (f.embeddable && !f.family.empty() && f.family[0] != '.') fams.insert(f.family);
  std::string out;
  for (auto& f : fams) out += f + "\n";
  return fl::dup_cstr(out);
}

}  // extern "C"

#include "edit_obj.inl"
#include "edit_flow.inl"
#include "edit_annot.inl"
