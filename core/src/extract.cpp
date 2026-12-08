// Ferramenta Extrair: gravadores da cena (SVG e EMF vetoriais, texto simples).
// A cena vem da pdfium (pdf.cpp, fl_pdf_scene); aqui não há pdfium.
#include <algorithm>
#include <array>
#include <cctype>
#include <cmath>
#include <cstring>
#include <map>

#include "common.hpp"
#include "scene.hpp"

namespace fl {
bool png_encode(int w, int h, const uint8_t* rgba, std::vector<uint8_t>& out);
}

namespace {

using fl::Scene;
using fl::SceneItem;
using fl::SceneSeg;

void utf8_append(std::string& s, char32_t c) {
  if (c < 0x80) {
    s += (char)c;
  } else if (c < 0x800) {
    s += (char)(0xC0 | (c >> 6));
    s += (char)(0x80 | (c & 0x3F));
  } else if (c < 0x10000) {
    s += (char)(0xE0 | (c >> 12));
    s += (char)(0x80 | ((c >> 6) & 0x3F));
    s += (char)(0x80 | (c & 0x3F));
  } else {
    s += (char)(0xF0 | (c >> 18));
    s += (char)(0x80 | ((c >> 12) & 0x3F));
    s += (char)(0x80 | ((c >> 6) & 0x3F));
    s += (char)(0x80 | (c & 0x3F));
  }
}

std::string num(double v) {
  if (std::fabs(v) < 5e-5) return "0";
  char b[32];
  std::snprintf(b, sizeof b, "%.4f", v);
  std::string s = b;
  while (s.back() == '0') s.pop_back();
  if (s.back() == '.') s.pop_back();
  return s;
}

std::string hex_rgb(uint32_t rgba) {
  char b[8];
  std::snprintf(b, sizeof b, "#%02x%02x%02x", (rgba >> 24) & 255, (rgba >> 16) & 255, (rgba >> 8) & 255);
  return b;
}

std::string xml_escape_char(char32_t c) {
  switch (c) {
    case '&': return "&amp;";
    case '<': return "&lt;";
    case '>': return "&gt;";
    case '"': return "&quot;";
    default: break;
  }
  std::string s;
  if (c < 0x20 && c != '\t') return " ";  // XML não aceita controles
  if (c >= 0xD800 && c <= 0xDFFF) return " ";
  utf8_append(s, c);
  return s;
}

std::string xml_escape(const std::string& in) {
  std::string o;
  for (char c : in) {
    if (c == '&') o += "&amp;";
    else if (c == '<') o += "&lt;";
    else if (c == '>') o += "&gt;";
    else if (c == '"') o += "&quot;";
    else if ((unsigned char)c < 0x20) o += ' ';
    else o += c;
  }
  return o;
}

std::string base64(const std::vector<uint8_t>& d) {
  static const char* T = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  std::string o;
  o.reserve((d.size() + 2) / 3 * 4);
  size_t i = 0;
  for (; i + 2 < d.size(); i += 3) {
    uint32_t v = (d[i] << 16) | (d[i + 1] << 8) | d[i + 2];
    o += T[v >> 18], o += T[(v >> 12) & 63], o += T[(v >> 6) & 63], o += T[v & 63];
  }
  if (i + 1 == d.size()) {
    uint32_t v = d[i] << 16;
    o += T[v >> 18], o += T[(v >> 12) & 63], o += "==";
  } else if (i + 2 == d.size()) {
    uint32_t v = (d[i] << 16) | (d[i + 1] << 8);
    o += T[v >> 18], o += T[(v >> 12) & 63], o += T[(v >> 6) & 63], o += '=';
  }
  return o;
}

std::string path_d(const std::vector<SceneSeg>& segs) {
  std::string d;
  for (const auto& s : segs) {
    switch (s.op) {
      case 'M': d += "M" + num(s.p[0]) + " " + num(s.p[1]); break;
      case 'L': d += "L" + num(s.p[0]) + " " + num(s.p[1]); break;
      case 'C':
        d += "C" + num(s.p[0]) + " " + num(s.p[1]) + " " + num(s.p[2]) + " " + num(s.p[3]) + " " + num(s.p[4]) +
             " " + num(s.p[5]);
        break;
      case 'Z': d += "Z"; break;
    }
  }
  return d;
}

// Família de fonte para CSS/LOGFONT: nome do PDF sem sufixos de estilo.
std::string clean_family(const std::string& f) {
  std::string s = f;
  auto plus = s.find('+');
  if (plus == 6) s = s.substr(7);
  for (const char* suf : {"-BoldItalic", "-BoldOblique", ",BoldItalic", "-Bold", ",Bold", "-Italic", ",Italic",
                          "-Oblique", "-Regular", ",Regular", "MT", "PSMT", "-Roman"}) {
    size_t n = std::strlen(suf);
    if (s.size() > n && s.compare(s.size() - n, n, suf) == 0) s.erase(s.size() - n);
  }
  for (char& c : s)
    if (c == '-' || c == '_') c = ' ';
  // "TimesNewRoman" -> "Times New Roman"; "DejaVuSans" -> "DejaVu Sans" (pedaços
  // de até 2 letras, como "Vu", ficam grudados no anterior)
  std::string o;
  if (s.find(' ') == std::string::npos) {
    for (size_t i = 0; i < s.size(); ++i) {
      if (i > 0 && std::isupper((unsigned char)s[i]) && std::islower((unsigned char)s[i - 1])) {
        size_t j = i + 1;
        while (j < s.size() && std::islower((unsigned char)s[j])) ++j;
        if (j - i > 2) o += ' ';
      }
      o += s[i];
    }
  } else {
    o = s;
  }
  return o.empty() ? "Arial" : o;
}

std::string generic_family(const std::string& fam) {
  std::string l;
  for (char c : fam) l += (char)std::tolower((unsigned char)c);
  if (l.find("courier") != std::string::npos || l.find("mono") != std::string::npos ||
      l.find("consol") != std::string::npos)
    return "monospace";
  if (l.find("times") != std::string::npos || l.find("serif") != std::string::npos ||
      l.find("georgia") != std::string::npos || l.find("garamond") != std::string::npos ||
      l.find("cambria") != std::string::npos || l.find("roman") != std::string::npos)
    return l.find("sans") != std::string::npos ? "sans-serif" : "serif";
  return "sans-serif";
}

// Posições dos caracteres no referencial da linha de base (u ao longo, v perpendicular).
void text_frame(const SceneItem& it, std::vector<double>& u, std::vector<double>& v) {
  double a = it.angle * 3.14159265358979323846 / 180.0, ca = std::cos(a), sa = std::sin(a);
  u.resize(it.cx.size());
  v.resize(it.cx.size());
  for (size_t i = 0; i < it.cx.size(); ++i) {
    double dx = it.cx[i] - it.cx[0], dy = it.cy[i] - it.cy[0];
    u[i] = dx * ca + dy * sa;
    v[i] = -dx * sa + dy * ca;
  }
}

}  // namespace

namespace fl {

// ---------------------------------------------------------------- SVG

std::string scene_svg(const Scene& s) {
  double w = s.rx1 - s.rx0, h = s.ry1 - s.ry0;
  std::string o;
  o += "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";
  o += "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" version=\"1.1\" width=\"" +
       num(w) + "pt\" height=\"" + num(h) + "pt\" viewBox=\"" + num(s.rx0) + " " + num(s.ry0) + " " + num(w) + " " +
       num(h) + "\">\n";
  o += "<defs>\n";
  if (s.clip_region)
    o += "<clipPath id=\"r\"><rect x=\"" + num(s.rx0) + "\" y=\"" + num(s.ry0) + "\" width=\"" + num(w) +
         "\" height=\"" + num(h) + "\"/></clipPath>\n";
  for (size_t c = 0; c < s.clips.size(); ++c)
    for (size_t k = 0; k < s.clips[c].size(); ++k)
      o += "<clipPath id=\"c" + std::to_string(c) + "_" + std::to_string(k) + "\"><path d=\"" +
           path_d(s.clips[c][k]) + "\"/></clipPath>\n";
  o += "</defs>\n";
  if (s.clip_region) o += "<g clip-path=\"url(#r)\">\n";

  std::vector<double> u, v;
  for (const auto& it : s.items) {
    if (it.kind == 1 && (it.invisible || it.text.empty())) continue;
    size_t open = 0;
    if (it.clip >= 0 && it.clip < (int)s.clips.size()) {
      for (size_t k = 0; k < s.clips[it.clip].size(); ++k, ++open)
        o += "<g clip-path=\"url(#c" + std::to_string(it.clip) + "_" + std::to_string(k) + ")\">";
    }
    if (it.kind == 0) {
      o += "<path d=\"" + path_d(it.segs) + "\"";
      if (it.fill) {
        o += " fill=\"" + hex_rgb(it.fill_rgba) + "\"";
        if ((it.fill_rgba & 255) != 255) o += " fill-opacity=\"" + num((it.fill_rgba & 255) / 255.0) + "\"";
        if (it.fill == 1) o += " fill-rule=\"evenodd\"";
      } else {
        o += " fill=\"none\"";
      }
      if (it.stroke) {
        o += " stroke=\"" + hex_rgb(it.stroke_rgba) + "\"";
        if ((it.stroke_rgba & 255) != 255) o += " stroke-opacity=\"" + num((it.stroke_rgba & 255) / 255.0) + "\"";
        // espessura 0 no PDF = a mais fina possível
        o += " stroke-width=\"" + num(it.width > 0 ? it.width : 0.25) + "\"";
        if (it.cap == 1) o += " stroke-linecap=\"round\"";
        if (it.cap == 2) o += " stroke-linecap=\"square\"";
        if (it.join == 1) o += " stroke-linejoin=\"round\"";
        if (it.join == 2) o += " stroke-linejoin=\"bevel\"";
        if (!it.dash.empty()) {
          o += " stroke-dasharray=\"";
          for (size_t i = 0; i < it.dash.size(); ++i) o += (i ? " " : "") + num(it.dash[i]);
          o += "\"";
          if (it.dash_phase != 0) o += " stroke-dashoffset=\"" + num(it.dash_phase) + "\"";
        }
      }
      o += "/>";
    } else if (it.kind == 1) {
      std::string fam = clean_family(it.family);
      text_frame(it, u, v);
      o += "<text xml:space=\"preserve\" font-family=\"'" + xml_escape(fam) + "', " + generic_family(fam) +
           "\" font-size=\"" + num(it.size) + "\"";
      if (it.bold) o += " font-weight=\"bold\"";
      if (it.italic) o += " font-style=\"italic\"";
      o += " fill=\"" + hex_rgb(it.color) + "\"";
      if ((it.color & 255) != 255) o += " fill-opacity=\"" + num((it.color & 255) / 255.0) + "\"";
      o += " transform=\"translate(" + num(it.cx[0]) + " " + num(it.cy[0]) + ")";
      if (std::fabs(it.angle) > 0.01) o += " rotate(" + num(it.angle) + ")";
      o += "\" x=\"";
      for (size_t i = 0; i < u.size(); ++i) o += (i ? " " : "") + num(u[i]);
      o += "\" y=\"";
      for (size_t i = 0; i < v.size(); ++i) o += (i ? " " : "") + num(v[i]);
      o += "\">";
      for (char32_t c : it.text) o += xml_escape_char(c);
      o += "</text>";
    } else if (it.kind == 2 && it.iw > 0 && it.ih > 0) {
      std::vector<uint8_t> png;
      if (png_encode(it.iw, it.ih, it.rgba.data(), png)) {
        std::string uri = "data:image/png;base64," + base64(png);
        o += "<image x=\"0\" y=\"0\" width=\"1\" height=\"1\" preserveAspectRatio=\"none\" transform=\"matrix(" +
             num(it.m[0]) + " " + num(it.m[1]) + " " + num(it.m[2]) + " " + num(it.m[3]) + " " + num(it.m[4]) + " " +
             num(it.m[5]) + ")\" xlink:href=\"" + uri + "\" href=\"" + uri + "\"/>";
      }
    }
    for (size_t k = 0; k < open; ++k) o += "</g>";
    o += "\n";
  }
  if (s.clip_region) o += "</g>\n";
  o += "</svg>\n";
  return o;
}

// ---------------------------------------------------------------- EMF
//
// Unidades lógicas = 1/20 de ponto. Janela = trecho exportado; dispositivo de
// referência a 96 ppp. Registros conforme [MS-EMF].

namespace {

struct Emf {
  std::vector<uint8_t> b;
  int records = 0;
  void u32(uint32_t v) { b.insert(b.end(), {(uint8_t)v, (uint8_t)(v >> 8), (uint8_t)(v >> 16), (uint8_t)(v >> 24)}); }
  void i32(int32_t v) { u32((uint32_t)v); }
  void u16(uint16_t v) { b.insert(b.end(), {(uint8_t)v, (uint8_t)(v >> 8)}); }
  void f32(float f) {
    uint32_t v;
    std::memcpy(&v, &f, 4);
    u32(v);
  }
  size_t begin(uint32_t type) {
    size_t at = b.size();
    u32(type);
    u32(0);  // tamanho, preenchido em end()
    return at;
  }
  void end(size_t at) {
    while ((b.size() - at) % 4) b.push_back(0);
    uint32_t n = (uint32_t)(b.size() - at);
    std::memcpy(&b[at + 4], &n, 4);
    ++records;
  }
  void simple(uint32_t type, std::initializer_list<int32_t> args) {
    size_t r = begin(type);
    for (int32_t a : args) i32(a);
    end(r);
  }
  void rect(int32_t l, int32_t t, int32_t r, int32_t bt) { i32(l), i32(t), i32(r), i32(bt); }
};

enum : uint32_t {
  kEmr_HEADER = 1, kEmr_POLYBEZIERTO = 5, kEmr_SETWINDOWEXTEX = 9, kEmr_SETWINDOWORGEX = 10, kEmr_SETVIEWPORTEXTEX = 11,
  kEmr_SETVIEWPORTORGEX = 12, kEmr_EOF = 14, kEmr_SETMAPMODE = 17, kEmr_SETBKMODE = 18, kEmr_SETPOLYFILLMODE = 19,
  kEmr_SETTEXTALIGN = 22, kEmr_SETTEXTCOLOR = 24, kEmr_MOVETOEX = 27, kEmr_INTERSECTCLIPRECT = 30, kEmr_SAVEDC = 33,
  kEmr_RESTOREDC = 34, kEmr_SELECTOBJECT = 37, kEmr_CREATEBRUSHINDIRECT = 39, kEmr_DELETEOBJECT = 40, kEmr_LINETO = 54,
  kEmr_BEGINPATH = 59, kEmr_ENDPATH = 60, kEmr_CLOSEFIGURE = 61, kEmr_FILLPATH = 62, kEmr_STROKEANDFILLPATH = 63,
  kEmr_STROKEPATH = 64, kEmr_SELECTCLIPPATH = 67, kEmr_STRETCHDIBITS = 81, kEmr_EXTCREATEFONTINDIRECTW = 82,
  kEmr_EXTTEXTOUTW = 84, kEmr_EXTCREATEPEN = 95, kEmr_ALPHABLEND = 114, kEmr_MODIFYWORLDTRANSFORM = 36,
};

uint32_t colorref(uint32_t rgba) { return ((rgba >> 24) & 255) | (((rgba >> 16) & 255) << 8) | (((rgba >> 8) & 255) << 16); }

}  // namespace

// Imagem girada -> bitmap alinhado à caixa (bilinear), cantos transparentes.
static SceneItem resample_rotated(const SceneItem& it) {
  SceneItem o;
  o.kind = 2;
  const double* m = it.m;
  double bw = std::max(1e-3, it.box[2] - it.box[0]), bh = std::max(1e-3, it.box[3] - it.box[1]);
  // mesma densidade de pixels da imagem original
  double det = std::fabs(m[0] * m[3] - m[1] * m[2]);
  double dens = std::sqrt((double)it.iw * it.ih / std::max(det, 1e-9));
  dens = std::min(dens, std::sqrt(40e6 / (bw * bh)));
  o.iw = std::max(1, (int)std::lround(bw * dens));
  o.ih = std::max(1, (int)std::lround(bh * dens));
  o.rgba.assign((size_t)o.iw * o.ih * 4, 0);
  // inversa de (s,t) -> X,Y
  double a = m[0], b = m[1], c = m[2], d = m[3], D = a * d - b * c;
  for (int y = 0; y < o.ih; ++y)
    for (int x = 0; x < o.iw; ++x) {
      double X = it.box[0] + (x + 0.5) / o.iw * bw - m[4], Y = it.box[1] + (y + 0.5) / o.ih * bh - m[5];
      double s = (d * X - c * Y) / D, t = (-b * X + a * Y) / D;
      double fx = s * it.iw - 0.5, fy = t * it.ih - 0.5;
      if (s < 0 || s > 1 || t < 0 || t > 1) continue;
      int x0 = (int)std::floor(fx), y0 = (int)std::floor(fy);
      double ax = fx - x0, ay = fy - y0;
      double acc[4] = {0, 0, 0, 0};
      for (int k = 0; k < 4; ++k) {
        int xx = std::clamp(x0 + (k & 1), 0, it.iw - 1), yy = std::clamp(y0 + (k >> 1), 0, it.ih - 1);
        double wgt = ((k & 1) ? ax : 1 - ax) * ((k >> 1) ? ay : 1 - ay);
        const uint8_t* p = &it.rgba[((size_t)yy * it.iw + xx) * 4];
        double pa = p[3] / 255.0;
        for (int ch = 0; ch < 3; ++ch) acc[ch] += p[ch] * pa * wgt;  // pré-multiplicado
        acc[3] += pa * wgt;
      }
      uint8_t* q = &o.rgba[((size_t)y * o.iw + x) * 4];
      if (acc[3] > 1e-6)
        for (int ch = 0; ch < 3; ++ch) q[ch] = (uint8_t)std::clamp(acc[ch] / acc[3] + 0.5, 0.0, 255.0);
      q[3] = (uint8_t)std::clamp(acc[3] * 255 + 0.5, 0.0, 255.0);
    }
  o.m[0] = bw, o.m[1] = 0, o.m[2] = 0, o.m[3] = bh, o.m[4] = it.box[0], o.m[5] = it.box[1];
  std::copy(it.box, it.box + 4, o.box);
  return o;
}

// Tracejado desmembrado em segmentos (EMF: nem todo leitor entende PS_USERSTYLE).
static std::vector<SceneSeg> dash_segments(const std::vector<SceneSeg>& segs, const std::vector<double>& dash, double phase) {
  double total = 0;
  for (double d : dash) total += d;
  std::vector<SceneSeg> out;
  if (total <= 1e-6) return segs;
  // polilinhas (curvas achatadas)
  std::vector<std::vector<std::pair<double, double>>> lines;
  double sx = 0, sy = 0, cx = 0, cy = 0;
  for (const auto& g : segs) {
    if (g.op == 'M') {
      lines.push_back({{g.p[0], g.p[1]}});
      sx = cx = g.p[0], sy = cy = g.p[1];
    } else if (g.op == 'L') {
      if (lines.empty()) lines.push_back({{cx, cy}});
      lines.back().push_back({g.p[0], g.p[1]});
      cx = g.p[0], cy = g.p[1];
    } else if (g.op == 'C') {
      if (lines.empty()) lines.push_back({{cx, cy}});
      for (int k = 1; k <= 16; ++k) {
        double t = k / 16.0, u = 1 - t;
        double x = u * u * u * cx + 3 * u * u * t * g.p[0] + 3 * u * t * t * g.p[2] + t * t * t * g.p[4];
        double y = u * u * u * cy + 3 * u * u * t * g.p[1] + 3 * u * t * t * g.p[3] + t * t * t * g.p[5];
        lines.back().push_back({x, y});
      }
      cx = g.p[4], cy = g.p[5];
    } else if (g.op == 'Z') {
      if (!lines.empty()) lines.back().push_back({sx, sy});
      cx = sx, cy = sy;
    }
  }
  for (const auto& ln : lines) {
    // posição no padrão
    double pos = std::fmod(phase, total);
    if (pos < 0) pos += total;
    size_t di = 0;
    while (pos >= dash[di]) {
      pos -= dash[di];
      di = (di + 1) % dash.size();
    }
    double left = dash[di] - pos;  // o que falta do traço/espaço atual
    bool on = di % 2 == 0, open = false;
    for (size_t i = 1; i < ln.size(); ++i) {
      double x0 = ln[i - 1].first, y0 = ln[i - 1].second, x1 = ln[i].first, y1 = ln[i].second;
      double len = std::hypot(x1 - x0, y1 - y0), t = 0;
      while (len - t > 1e-9) {
        double step = std::min(left, len - t);
        double ax = x0 + (x1 - x0) * t / len, ay = y0 + (y1 - y0) * t / len;
        double bx = x0 + (x1 - x0) * (t + step) / len, by = y0 + (y1 - y0) * (t + step) / len;
        if (on) {
          if (!open) out.push_back(SceneSeg{'M', {ax, ay, 0, 0, 0, 0}});
          out.push_back(SceneSeg{'L', {bx, by, 0, 0, 0, 0}});
          open = true;
        }
        t += step;
        left -= step;
        if (left <= 1e-9) {
          di = (di + 1) % dash.size();
          left = dash[di];
          on = di % 2 == 0;
          open = false;
        }
      }
    }
  }
  return out;
}

// Cópia da cena com a origem no canto do trecho (o EMF começa em 0,0).
static Scene shifted(const Scene& in) {
  Scene s = in;
  double ox = in.rx0, oy = in.ry0;
  auto mv = [&](std::vector<SceneSeg>& segs) {
    for (auto& g : segs)
      for (int k = 0; k < 6; k += 2) g.p[k] -= ox, g.p[k + 1] -= oy;
  };
  for (auto& c : s.clips)
    for (auto& p : c) mv(p);
  for (auto& it : s.items) {
    mv(it.segs);
    it.box[0] -= ox, it.box[2] -= ox, it.box[1] -= oy, it.box[3] -= oy;
    for (auto& x : it.cx) x -= ox;
    for (auto& y : it.cy) y -= oy;
    it.m[4] -= ox, it.m[5] -= oy;
  }
  s.rx0 = 0, s.ry0 = 0, s.rx1 = in.rx1 - ox, s.ry1 = in.ry1 - oy;
  return s;
}

std::vector<uint8_t> scene_emf(const Scene& in) {
  // MM_TEXT sobre um dispositivo de referência de 1440 ppp: 1 unidade = 1/20 pt.
  // (Sem modos de mapeamento: o LibreOffice ignora janela/viewport e o Word
  // e o Office respeitam o cabeçalho.)
  const Scene s = shifted(in);
  const double K = 20;
  auto X = [&](double x) { return (int32_t)std::lround(x * K); };
  double w = std::max(1.0, s.rx1 - s.rx0), h = std::max(1.0, s.ry1 - s.ry0);
  int32_t dev_w = X(w), dev_h = X(h);
  int32_t frame_w = (int32_t)std::lround(w / 72 * 2540), frame_h = (int32_t)std::lround(h / 72 * 2540);

  Emf e;
  // cabeçalho (nBytes e nRecords preenchidos no fim)
  size_t hdr = e.begin(kEmr_HEADER);
  e.rect(0, 0, dev_w - 1, dev_h - 1);      // rclBounds (unidades do dispositivo)
  e.rect(0, 0, frame_w - 1, frame_h - 1);  // rclFrame (0,01 mm)
  e.u32(0x464D4520);                       // " EMF"
  e.u32(0x10000);
  e.u32(0);  // nBytes
  e.u32(0);  // nRecords
  e.u16(4);  // nHandles: 0 + caneta + pincel + fonte
  e.u16(0);
  e.u32(0), e.u32(0), e.u32(0);  // descrição, paleta
  e.i32(14400), e.i32(14400);    // szlDevice ...
  e.i32(254), e.i32(254);        // ... em szlMillimeters = 1440 ppp
  e.u32(0), e.u32(0), e.u32(0);  // pixel format, OpenGL
  e.i32(254000), e.i32(254000);  // szlMicrometers
  e.end(hdr);

  e.simple(kEmr_SETBKMODE, {1});      // TRANSPARENT
  e.simple(kEmr_SETTEXTALIGN, {24});  // TA_BASELINE | TA_LEFT
  // sempre há um recorte (o trecho), para que SELECTCLIPPATH com RGN_AND seja bem definido
  e.simple(kEmr_INTERSECTCLIPRECT, {X(s.rx0), X(s.ry0), X(s.rx1), X(s.ry1)});

  auto emit_path = [&](const std::vector<SceneSeg>& segs) {
    e.simple(kEmr_BEGINPATH, {});
    for (const auto& g : segs) {
      if (g.op == 'M') {
        e.simple(kEmr_MOVETOEX, {X(g.p[0]), X(g.p[1])});
      } else if (g.op == 'L') {
        e.simple(kEmr_LINETO, {X(g.p[0]), X(g.p[1])});
      } else if (g.op == 'C') {
        size_t r = e.begin(kEmr_POLYBEZIERTO);
        int32_t x0 = std::min({X(g.p[0]), X(g.p[2]), X(g.p[4])}), x1 = std::max({X(g.p[0]), X(g.p[2]), X(g.p[4])});
        int32_t y0 = std::min({X(g.p[1]), X(g.p[3]), X(g.p[5])}), y1 = std::max({X(g.p[1]), X(g.p[3]), X(g.p[5])});
        e.rect(x0, y0, x1, y1);
        e.u32(3);
        for (int k = 0; k < 6; ++k) e.i32(X(g.p[k]));
        e.end(r);
      } else if (g.op == 'Z') {
        e.simple(kEmr_CLOSEFIGURE, {});
      }
    }
    e.simple(kEmr_ENDPATH, {});
  };
  auto bounds = [&](const SceneItem& it) { return std::array<int32_t, 4>{X(it.box[0]), X(it.box[1]), X(it.box[2]), X(it.box[3])}; };

  for (const auto& it : s.items) {
    if (it.kind == 1 && (it.invisible || it.text.empty())) continue;
    bool clipped = it.clip >= 0 && it.clip < (int)s.clips.size();
    if (clipped) {
      e.simple(kEmr_SAVEDC, {});
      for (const auto& cp : s.clips[it.clip]) {
        e.simple(kEmr_SETPOLYFILLMODE, {2});
        emit_path(cp);
        e.simple(kEmr_SELECTCLIPPATH, {1});  // RGN_AND
      }
    }
    auto bb = bounds(it);
    if (it.kind == 0) {
      if (it.fill) {
        size_t r = e.begin(kEmr_CREATEBRUSHINDIRECT);
        e.u32(2);
        e.u32(0);  // BS_SOLID
        e.u32(colorref(it.fill_rgba));
        e.u32(0);
        e.end(r);
        e.simple(kEmr_SELECTOBJECT, {2});
        e.simple(kEmr_SETPOLYFILLMODE, {it.fill == 1 ? 1 : 2});
      }
      if (it.stroke) {
        uint32_t style = 0x10000;  // PS_GEOMETRIC
        style |= it.cap == 1 ? 0x0 : it.cap == 2 ? 0x100 : 0x200;
        style |= it.join == 1 ? 0x0 : it.join == 2 ? 0x1000 : 0x2000;
        std::vector<uint32_t> dash;  // o tracejado vai desmembrado no caminho (ver abaixo)
        size_t r = e.begin(kEmr_EXTCREATEPEN);
        e.u32(1);
        e.u32(0), e.u32(0), e.u32(0), e.u32(0);  // sem bitmap
        e.u32(style);
        e.u32((uint32_t)std::max<long>(1, std::lround((it.width > 0 ? it.width : 0.25) * K)));
        e.u32(0);  // BS_SOLID
        e.u32(colorref(it.stroke_rgba));
        e.u32(0);
        e.u32((uint32_t)dash.size());
        for (uint32_t d : dash) e.u32(d);
        e.end(r);
        e.simple(kEmr_SELECTOBJECT, {1});
      }
      bool dashed = it.stroke && !it.dash.empty();
      if (dashed) {
        // preenchimento com o contorno original; traço com os segmentos do tracejado
        if (it.fill) {
          emit_path(it.segs);
          size_t r = e.begin(kEmr_FILLPATH);
          e.rect(bb[0], bb[1], bb[2], bb[3]);
          e.end(r);
        }
        emit_path(dash_segments(it.segs, it.dash, it.dash_phase));
        size_t r = e.begin(kEmr_STROKEPATH);
        e.rect(bb[0], bb[1], bb[2], bb[3]);
        e.end(r);
      } else if (it.fill || it.stroke) {
        emit_path(it.segs);
        uint32_t op = it.fill && it.stroke ? kEmr_STROKEANDFILLPATH : it.fill ? kEmr_FILLPATH : kEmr_STROKEPATH;
        size_t r = e.begin(op);
        e.rect(bb[0], bb[1], bb[2], bb[3]);
        e.end(r);
      }
      if (it.stroke) {
        e.simple(kEmr_SELECTOBJECT, {(int32_t)0x80000008});  // NULL_PEN
        e.simple(kEmr_DELETEOBJECT, {1});
      }
      if (it.fill) {
        e.simple(kEmr_SELECTOBJECT, {(int32_t)0x80000005});  // NULL_BRUSH
        e.simple(kEmr_DELETEOBJECT, {2});
      }
    } else if (it.kind == 1) {
      // fonte
      std::string fam = clean_family(it.family);
      std::u16string face;
      for (char c : fam) face += (char16_t)(unsigned char)c;
      if (face.size() > 31) face.resize(31);
      int esc = (int)std::lround(-it.angle * 10);
      esc = ((esc % 3600) + 3600) % 3600;
      size_t r = e.begin(kEmr_EXTCREATEFONTINDIRECTW);
      e.u32(3);
      e.i32(-(int32_t)std::lround(it.size * K));  // altura do caractere (sem entrelinha)
      e.i32(0);
      e.i32(esc), e.i32(esc);
      e.i32(it.bold ? 700 : 400);
      // família genérica: sem a fonte instalada, o leitor escolhe uma parecida
      std::string gen = generic_family(fam);
      uint8_t pitch_family = gen == "serif" ? 0x12 : gen == "monospace" ? 0x31 : 0x22;  // FF_ROMAN/FF_MODERN/FF_SWISS
      e.b.insert(e.b.end(), {(uint8_t)(it.italic ? 1 : 0), 0, 0, 1 /* DEFAULT_CHARSET */, 0, 0, 4 /* ANTIALIASED */,
                             pitch_family});
      for (int k = 0; k < 32; ++k) e.u16(k < (int)face.size() ? face[k] : 0);
      e.end(r);
      e.simple(kEmr_SELECTOBJECT, {3});
      e.simple(kEmr_SETTEXTCOLOR, {(int32_t)colorref(it.color)});
      // texto em UTF-16 e avanço de cada unidade
      std::vector<double> u, v;
      text_frame(it, u, v);
      std::u16string w16;
      std::vector<int32_t> dx;
      for (size_t i = 0; i < it.text.size(); ++i) {
        double next = i + 1 < u.size() ? u[i + 1] : u[i] + it.size * 0.5;
        int32_t adv = (int32_t)(std::lround(next * K) - std::lround(u[i] * K));
        char32_t c = it.text[i];
        if (c < 0x20) c = ' ';
        if (c >= 0x10000) {
          c -= 0x10000;
          w16 += (char16_t)(0xD800 + (c >> 10));
          w16 += (char16_t)(0xDC00 + (c & 0x3FF));
          dx.push_back(adv);
          dx.push_back(0);
        } else {
          w16 += (char16_t)c;
          dx.push_back(adv);
        }
      }
      r = e.begin(kEmr_EXTTEXTOUTW);
      e.rect(bb[0], bb[1], bb[2], bb[3]);
      e.u32(1);  // GM_COMPATIBLE
      e.f32(0), e.f32(0);
      // EMRTEXT
      e.i32(X(it.cx[0])), e.i32(X(it.cy[0]));
      e.u32((uint32_t)w16.size());
      uint32_t off_string = 76;
      uint32_t str_bytes = (uint32_t)((w16.size() * 2 + 3) / 4 * 4);
      e.u32(off_string);
      e.u32(0);  // opções
      e.rect(0, 0, -1, -1);
      e.u32(off_string + str_bytes);
      for (char16_t c : w16) e.u16(c);
      while ((e.b.size() - r) % 4) e.b.push_back(0);
      for (int32_t d : dx) e.i32(d);
      e.end(r);
      e.simple(kEmr_SELECTOBJECT, {(int32_t)0x8000000D});  // SYSTEM_FONT
      e.simple(kEmr_DELETEOBJECT, {3});
    } else if (it.kind == 2 && it.iw > 0 && it.ih > 0) {
      bool alpha = false;
      for (size_t i = 3; i < it.rgba.size(); i += 4)
        if (it.rgba[i] != 255) {
          alpha = true;
          break;
        }
      // Giro qualquer: o LibreOffice (e outros leitores) não aplicam a
      // transformação de mundo a bitmaps; a imagem vai pré-girada, alinhada à
      // caixa, com os cantos transparentes.
      SceneItem rot;
      const SceneItem* src_it = &it;
      {
        const double* m0 = it.m;
        const double e0 = 1e-6 * (std::fabs(m0[0]) + std::fabs(m0[1]) + std::fabs(m0[2]) + std::fabs(m0[3]));
        bool st = std::fabs(m0[1]) <= e0 && std::fabs(m0[2]) <= e0, qu = std::fabs(m0[0]) <= e0 && std::fabs(m0[3]) <= e0;
        double det = m0[0] * m0[3] - m0[1] * m0[2];
        if (!st && !qu && std::fabs(det) > 1e-12) {
          rot = resample_rotated(it);
          src_it = &rot;
          alpha = true;
        }
      }
      const SceneItem& im = *src_it;
      const double* m = im.m;
      const double eps = 1e-6 * (std::fabs(m[0]) + std::fabs(m[1]) + std::fabs(m[2]) + std::fabs(m[3]));
      bool straight = std::fabs(m[1]) <= eps && std::fabs(m[2]) <= eps;  // sem giro (pode espelhar)
      bool quarter = std::fabs(m[0]) <= eps && std::fabs(m[3]) <= eps;   // giro de 90°
      bool world = !straight && !quarter;                                  // giro qualquer
      // pixels de saída (ow × oh) e, para cada um, o pixel de origem
      int ow = quarter ? im.ih : im.iw, oh = quarter ? im.iw : im.ih;
      auto src = [&](int ox, int oy) -> const uint8_t* {
        int xs = ox, ys = oy;
        if (straight) {
          xs = m[0] >= 0 ? ox : im.iw - 1 - ox;
          ys = m[3] >= 0 ? oy : im.ih - 1 - oy;
        } else if (quarter) {
          xs = m[1] >= 0 ? oy : im.iw - 1 - oy;
          ys = m[2] >= 0 ? ox : im.ih - 1 - ox;
        }
        return &im.rgba[((size_t)ys * im.iw + xs) * 4];
      };
      // DIB de 32 bits de baixo para cima, BGRA (pré-multiplicado se houver transparência)
      std::vector<uint8_t> bits((size_t)ow * oh * 4);
      for (int y = 0; y < oh; ++y)
        for (int x = 0; x < ow; ++x) {
          const uint8_t* p = src(x, y);
          uint8_t* q = &bits[((size_t)(oh - 1 - y) * ow + x) * 4];
          unsigned a = alpha ? p[3] : 255;
          q[0] = (uint8_t)(p[2] * a / 255), q[1] = (uint8_t)(p[1] * a / 255), q[2] = (uint8_t)(p[0] * a / 255);
          q[3] = (uint8_t)(alpha ? p[3] : 0);
        }
      int32_t dx0 = bb[0], dy0 = bb[1], dw = std::max(1, bb[2] - bb[0]), dh = std::max(1, bb[3] - bb[1]);
      if (world) {
        // desenha em (0,0)-(iw,ih) com uma transformação de mundo
        e.simple(kEmr_SAVEDC, {});
        size_t r = e.begin(kEmr_MODIFYWORLDTRANSFORM);
        e.f32((float)(m[0] / im.iw * K)), e.f32((float)(m[1] / im.iw * K));
        e.f32((float)(m[2] / im.ih * K)), e.f32((float)(m[3] / im.ih * K));
        e.f32((float)(m[4] * K)), e.f32((float)(m[5] * K));
        e.u32(2);  // MWT_LEFTMULTIPLY
        e.end(r);
        dx0 = 0, dy0 = 0, dw = ow, dh = oh;
      }
      auto bmi = [&]() {
        e.u32(40), e.i32(ow), e.i32(oh), e.u16(1), e.u16(32), e.u32(0), e.u32((uint32_t)bits.size());
        e.u32(0), e.u32(0), e.u32(0), e.u32(0);
      };
      if (!alpha) {
        size_t r = e.begin(kEmr_STRETCHDIBITS);
        e.rect(dx0, dy0, dx0 + dw, dy0 + dh);
        e.i32(dx0), e.i32(dy0);
        e.i32(0), e.i32(0), e.i32(ow), e.i32(oh);
        e.u32(80), e.u32(40), e.u32(120), e.u32((uint32_t)bits.size());
        e.u32(0);           // DIB_RGB_COLORS
        e.u32(0x00CC0020);  // SRCCOPY
        e.i32(dw), e.i32(dh);
        bmi();
        e.b.insert(e.b.end(), bits.begin(), bits.end());
        e.end(r);
      } else {
        size_t r = e.begin(kEmr_ALPHABLEND);
        e.rect(dx0, dy0, dx0 + dw, dy0 + dh);
        e.i32(dx0), e.i32(dy0), e.i32(dw), e.i32(dh);
        e.u32(0x01FF0000);  // AC_SRC_OVER, alfa constante 255, AC_SRC_ALPHA
        e.i32(0), e.i32(0);
        e.f32(1), e.f32(0), e.f32(0), e.f32(1), e.f32(0), e.f32(0);  // xformSrc
        e.u32(0);  // crBkColorSrc
        e.u32(0);  // DIB_RGB_COLORS
        e.u32(108), e.u32(40), e.u32(148), e.u32((uint32_t)bits.size());
        e.i32(ow), e.i32(oh);
        bmi();
        e.b.insert(e.b.end(), bits.begin(), bits.end());
        e.end(r);
      }
      if (world) e.simple(kEmr_RESTOREDC, {-1});
    }
    if (clipped) e.simple(kEmr_RESTOREDC, {-1});
  }

  size_t r = e.begin(kEmr_EOF);
  e.u32(0), e.u32(16), e.u32(20);
  e.end(r);
  uint32_t nbytes = (uint32_t)e.b.size(), nrec = (uint32_t)e.records;
  std::memcpy(&e.b[hdr + 48], &nbytes, 4);
  std::memcpy(&e.b[hdr + 52], &nrec, 4);
  return e.b;
}

// ---------------------------------------------------------------- texto

std::string scene_text(const Scene& s) {
  struct Ch {
    double x, y, size, w;
    char32_t c;
  };
  std::vector<Ch> chars;
  for (const auto& it : s.items) {
    if (it.kind != 1) continue;
    for (size_t i = 0; i < it.text.size() && i < it.cx.size(); ++i) {
      double x = it.cx[i], y = it.cy[i];
      if (x < s.rx0 - 0.5 || x > s.rx1 + 0.5 || y < s.ry0 - 0.5 || y > s.ry1 + it.size * 0.3) continue;
      chars.push_back({x, y, it.size, i < it.cw.size() ? it.cw[i] : 0.0, it.text[i]});
    }
  }
  // linhas: agrupa por linha de base
  std::stable_sort(chars.begin(), chars.end(), [](const Ch& a, const Ch& b) { return a.y < b.y; });
  std::vector<std::vector<Ch>> lines;
  for (const auto& c : chars) {
    if (!lines.empty()) {
      const Ch& ref = lines.back().front();
      if (std::fabs(c.y - ref.y) < std::max(1.0, std::min(c.size, ref.size) * 0.45)) {
        lines.back().push_back(c);
        continue;
      }
    }
    lines.push_back({c});
  }
  std::string out;
  for (auto& ln : lines) {
    std::stable_sort(ln.begin(), ln.end(), [](const Ch& a, const Ch& b) { return a.x < b.x; });
    std::string line;
    double prev_end = -1e9, prev_x = -1e9;
    char32_t prev_c = ' ';
    for (const auto& c : ln) {
      if (c.c == '\r' || c.c == '\n') continue;
      // espaço quando há uma lacuna depois do fim do caractere anterior
      // (sem largura conhecida, estima meia letra)
      if (prev_end > -1e8 && c.x - prev_end > c.size * 0.2 && prev_c != ' ' && c.c != ' ') line += ' ';
      if (c.c == ' ' && prev_c == ' ') continue;
      utf8_append(line, c.c);
      // ligadura ("fi"): as letras saem com a mesma origem e cada uma com uma
      // fração da largura; o fim é a soma
      double end = c.x + (c.w > 0 ? c.w : 0.0);
      if (prev_end < -1e8) prev_end = c.w > 0 ? end : c.x + c.size * 0.5;
      else if (std::fabs(c.x - prev_x) < 0.01) prev_end += c.w;
      else prev_end = std::max(prev_end, end);
      prev_x = c.x;
      prev_c = c.c;
    }
    while (!line.empty() && line.back() == ' ') line.pop_back();
    out += line + "\n";
  }
  return out;
}

}  // namespace fl
