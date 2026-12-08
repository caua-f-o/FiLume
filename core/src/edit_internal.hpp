// Editor de PDF: tipos compartilhados entre edit.cpp (página, parágrafos,
// reescrita) e edit_fonts.cpp (fontes do sistema, HarfBuzz, embutimento).
#pragma once

#include <cmath>
#include <cstdint>
#include <map>
#include <memory>
#include <set>
#include <string>
#include <vector>

#include <qpdf/QPDF.hh>
#include <qpdf/QPDFObjectHandle.hh>

namespace fl::edit {

using QH = QPDFObjectHandle;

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
  bool identity() const {
    return std::fabs(a - 1) < 1e-9 && std::fabs(b) < 1e-9 && std::fabs(c) < 1e-9 && std::fabs(d - 1) < 1e-9 &&
           std::fabs(e) < 1e-9 && std::fabs(f) < 1e-9;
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
  void add(const R& r) {
    if (r.empty()) return;
    add(r.x0, r.y0);
    add(r.x1, r.y1);
  }
  bool inside(const R& o, double tol = 0) const {
    return x0 >= o.x0 - tol && y0 >= o.y0 - tol && x1 <= o.x1 + tol && y1 <= o.y1 + tol;
  }
  bool touches(const R& o) const { return x0 <= o.x1 && o.x0 <= x1 && y0 <= o.y1 && o.y0 <= y1; }
};

std::string num(double v);
double numv(QH o, double def = 0);
std::string hex_bytes(const std::string& bytes);
std::string utf8(const std::u32string& s);
std::u32string utf32(const std::string& s);

// ------------------------------------------------------------------ fontes do sistema

// Uma face instalada (ou incluída no FiLume) que pode ser embutida.
struct FaceInfo {
  std::string path;
  int index = 0;           // índice na coleção (.ttc)
  std::string family;      // "Calibri"
  std::string style;       // "Bold Italic"
  std::string psname;      // "Calibri-BoldItalic"
  bool bold = false, italic = false;
  bool embeddable = true;  // OS/2 fsType permite embutir
  bool cff = false;        // contornos CFF (OTTO)
  bool bundled = false;    // pasta fonts\ do FiLume
};

// Índice das fontes (montado uma vez, na primeira chamada).
const std::vector<FaceInfo>& font_index();
// Melhor face para (família, negrito, itálico); serif decide o fallback.
// `substituted` recebe true quando a família pedida não existe.
const FaceInfo* find_face(const std::string& family, bool bold, bool italic, bool serif, bool* substituted);
// Família, negrito e itálico a partir do /BaseFont de uma fonte do PDF.
void family_of(const std::string& basefont, std::string& family, bool& bold, bool& italic);

// Fonte carregada pelo HarfBuzz (opaca para edit.cpp).
struct Shaper;
std::shared_ptr<Shaper> load_shaper(const FaceInfo& f);

struct ShapedGlyph {
  uint32_t gid = 0;
  uint32_t cluster = 0;  // índice do caractere (no texto passado)
  double adv = 0;        // avanço em unidades de 1/1000 em (já com kerning)
  double dx = 0, dy = 0; // deslocamento em 1/1000 em
};
// Mede/posiciona `text` (sem ligaduras, com kerning). Devolve false se algum
// caractere não existe na fonte (`missing` recebe o primeiro deles).
bool shape(Shaper& s, const std::u32string& text, std::vector<ShapedGlyph>& out, char32_t* missing);
double shaper_width(Shaper& s, uint32_t gid);  // largura padrão (hmtx) em 1/1000
void shaper_metrics(Shaper& s, double& ascent, double& descent, double& line_gap, double& underline_pos,
                    double& underline_thick);  // em 1/1000 em
// Subconjunto (mantém os GIDs) com os glifos usados. Vazio em caso de falha.
std::string subset_font(Shaper& s, const std::set<uint32_t>& gids);
std::string full_font_bytes(Shaper& s);
uint32_t shaper_glyph_count(Shaper& s);
bool shaper_has(Shaper& s, char32_t c);  // a fonte tem glifo para c
std::string shaper_psname(Shaper& s);

}  // namespace fl::edit
