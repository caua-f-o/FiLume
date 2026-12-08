// Editor de PDF: fontes. Índice das fontes instaladas (e das incluídas na
// pasta fonts\ do FiLume), escolha da face para uma família/estilo, medição e
// posicionamento com o HarfBuzz e subconjunto para embutir no PDF.

#include <algorithm>
#include <cstring>
#include <filesystem>
#include <mutex>
#include <unordered_map>

#include <harfbuzz/hb-ot.h>
#include <harfbuzz/hb-subset.h>
#include <harfbuzz/hb.h>

#include "common.hpp"
#include "edit_internal.hpp"

namespace fl::edit {

// ------------------------------------------------------------------ utilidades

std::string num(double v) {
  if (std::fabs(v) < 5e-5) return "0";
  char b[48];
  std::snprintf(b, sizeof b, "%.4f", v);
  std::string s(b);
  while (s.back() == '0') s.pop_back();
  if (s.back() == '.') s.pop_back();
  return s;
}

double numv(QH o, double def) {
  if (o.isInteger()) return (double)o.getIntValue();
  if (o.isReal()) return o.getNumericValue();
  return def;
}

std::string hex_bytes(const std::string& bytes) {
  static const char* H = "0123456789ABCDEF";
  std::string s = "<";
  for (unsigned char c : bytes) {
    s += H[c >> 4];
    s += H[c & 15];
  }
  return s + ">";
}

std::string utf8(const std::u32string& s) {
  std::string o;
  for (char32_t c : s) {
    if (c < 0x80) {
      o += (char)c;
    } else if (c < 0x800) {
      o += (char)(0xC0 | (c >> 6));
      o += (char)(0x80 | (c & 0x3F));
    } else if (c < 0x10000) {
      o += (char)(0xE0 | (c >> 12));
      o += (char)(0x80 | ((c >> 6) & 0x3F));
      o += (char)(0x80 | (c & 0x3F));
    } else {
      o += (char)(0xF0 | (c >> 18));
      o += (char)(0x80 | ((c >> 12) & 0x3F));
      o += (char)(0x80 | ((c >> 6) & 0x3F));
      o += (char)(0x80 | (c & 0x3F));
    }
  }
  return o;
}

std::u32string utf32(const std::string& s) {
  std::u32string o;
  size_t i = 0;
  while (i < s.size()) {
    unsigned char c = (unsigned char)s[i];
    char32_t cp = 0xFFFD;
    int n = 1;
    if (c < 0x80) {
      cp = c;
    } else if ((c >> 5) == 6 && i + 1 < s.size()) {
      cp = ((c & 0x1F) << 6) | (s[i + 1] & 0x3F);
      n = 2;
    } else if ((c >> 4) == 14 && i + 2 < s.size()) {
      cp = ((c & 0x0F) << 12) | ((s[i + 1] & 0x3F) << 6) | (s[i + 2] & 0x3F);
      n = 3;
    } else if ((c >> 3) == 30 && i + 3 < s.size()) {
      cp = ((c & 0x07) << 18) | ((s[i + 1] & 0x3F) << 12) | ((s[i + 2] & 0x3F) << 6) | (s[i + 3] & 0x3F);
      n = 4;
    }
    o += cp;
    i += (size_t)n;
  }
  return o;
}

namespace {

std::string norm(const std::string& s) {
  std::string o;
  for (char c : s)
    if (std::isalnum((unsigned char)c)) o += (char)std::tolower((unsigned char)c);
  return o;
}

// ------------------------------------------------------------------ leitura mínima de SFNT

struct Reader {
  FILE* f = nullptr;
  ~Reader() {
    if (f) std::fclose(f);
  }
  bool at(uint64_t off, void* buf, size_t n) {
    if (!f || std::fseek(f, (long)off, SEEK_SET) != 0) return false;
    return std::fread(buf, 1, n, f) == n;
  }
};

uint16_t be16(const uint8_t* p) { return (uint16_t)((p[0] << 8) | p[1]); }
uint32_t be32(const uint8_t* p) { return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) | ((uint32_t)p[2] << 8) | p[3]; }

std::string utf16be(const uint8_t* p, size_t n) {
  std::u32string u;
  for (size_t i = 0; i + 1 < n; i += 2) {
    char32_t c = be16(p + i);
    if (c >= 0xD800 && c < 0xDC00 && i + 3 < n) {
      char32_t lo = be16(p + i + 2);
      c = 0x10000 + ((c - 0xD800) << 10) + (lo - 0xDC00);
      i += 2;
    }
    u += c;
  }
  return utf8(u);
}

// Lê uma face (offset da tabela de diretório) e preenche FaceInfo.
bool read_face(Reader& r, uint64_t base, FaceInfo& fi) {
  uint8_t hdr[12];
  if (!r.at(base, hdr, 12)) return false;
  uint32_t tag = be32(hdr);
  if (tag != 0x00010000 && tag != 0x4F54544F /*OTTO*/ && tag != 0x74727565 /*true*/) return false;
  fi.cff = tag == 0x4F54544F;
  int n = be16(hdr + 4);
  if (n <= 0 || n > 200) return false;
  std::vector<uint8_t> dir((size_t)n * 16);
  if (!r.at(base + 12, dir.data(), dir.size())) return false;
  uint32_t name_off = 0, name_len = 0, os2_off = 0, os2_len = 0, head_off = 0, glyf = 0, cff = 0;
  for (int i = 0; i < n; ++i) {
    const uint8_t* e = &dir[(size_t)i * 16];
    uint32_t t = be32(e), off = be32(e + 8), len = be32(e + 12);
    if (t == 0x6E616D65) name_off = off, name_len = len;
    if (t == 0x4F532F32) os2_off = off, os2_len = len;
    if (t == 0x68656164) head_off = off;
    if (t == 0x676C7966) glyf = 1;
    if (t == 0x43464620) cff = 1;
  }
  if (!name_off || name_len < 6 || name_len > (1u << 20) || (!glyf && !cff)) return false;
  std::vector<uint8_t> nt(name_len);
  if (!r.at(name_off, nt.data(), nt.size())) return false;
  int count = be16(&nt[2]), str = be16(&nt[4]);
  // melhor registro por ID: Windows/Unicode inglês > Windows/Unicode qualquer > Mac/Roman
  std::map<int, std::pair<int, std::string>> best;
  for (int i = 0; i < count && 6 + (size_t)i * 12 + 12 <= nt.size(); ++i) {
    const uint8_t* rec = &nt[6 + (size_t)i * 12];
    int plat = be16(rec), enc = be16(rec + 2), lang = be16(rec + 4), id = be16(rec + 6), len = be16(rec + 8),
        off = be16(rec + 10);
    if (id != 1 && id != 2 && id != 6 && id != 16 && id != 17) continue;
    if ((size_t)str + off + len > nt.size()) continue;
    int score = 0;
    std::string v;
    if (plat == 3 && (enc == 1 || enc == 10)) {
      score = lang == 0x0409 ? 3 : 2;
      v = utf16be(&nt[(size_t)str + off], (size_t)len);
    } else if (plat == 0) {
      score = 2;
      v = utf16be(&nt[(size_t)str + off], (size_t)len);
    } else if (plat == 1 && enc == 0) {
      score = 1;
      v.assign((const char*)&nt[(size_t)str + off], (size_t)len);
    } else {
      continue;
    }
    auto it = best.find(id);
    if (it == best.end() || it->second.first < score) best[id] = {score, v};
  }
  auto get = [&](int id) { return best.count(id) ? best[id].second : std::string(); };
  fi.family = get(16).empty() ? get(1) : get(16);
  fi.style = get(17).empty() ? get(2) : get(17);
  fi.psname = get(6);
  if (fi.family.empty()) return false;
  std::string ls = fl::lower(fi.style);
  fi.bold = ls.find("bold") != std::string::npos || ls.find("black") != std::string::npos ||
            ls.find("heavy") != std::string::npos;
  fi.italic = ls.find("italic") != std::string::npos || ls.find("oblique") != std::string::npos;
  if (os2_off && os2_len >= 64) {
    uint8_t o[64];
    if (r.at(os2_off, o, 64)) {
      int weight = be16(o + 4);
      uint16_t fs_type = be16(o + 8), sel = be16(o + 62);
      if (weight >= 600) fi.bold = true;
      if (sel & 1) fi.italic = true;
      if (sel & 0x20) fi.bold = true;
      // bit 1: licença restrita; bit 9: só bitmap
      fi.embeddable = !(fs_type & 0x0002) && !(fs_type & 0x0200);
    }
  } else if (head_off) {
    uint8_t h[54];
    if (r.at(head_off, h, 54)) {
      uint16_t mac = be16(h + 44);
      fi.bold = fi.bold || (mac & 1);
      fi.italic = fi.italic || (mac & 2);
    }
  }
  return true;
}

void scan_file(const std::string& path, bool bundled, std::vector<FaceInfo>& out) {
  Reader r;
  r.f = fl::open_file(path, "rb");
  if (!r.f) return;
  uint8_t hdr[12];
  if (!r.at(0, hdr, 12)) return;
  std::vector<uint64_t> bases;
  if (be32(hdr) == 0x74746366 /*ttcf*/) {
    uint32_t n = be32(hdr + 8);
    if (n == 0 || n > 64) return;
    std::vector<uint8_t> offs(n * 4);
    if (!r.at(12, offs.data(), offs.size())) return;
    for (uint32_t i = 0; i < n; ++i) bases.push_back(be32(&offs[i * 4]));
  } else {
    bases.push_back(0);
  }
  for (size_t i = 0; i < bases.size(); ++i) {
    FaceInfo fi;
    fi.path = path;
    fi.index = (int)i;
    fi.bundled = bundled;
    if (read_face(r, bases[i], fi)) out.push_back(fi);
  }
}

void scan_dir(const std::string& dir, bool bundled, int depth, std::vector<FaceInfo>& out) {
  namespace fs = std::filesystem;
  std::error_code ec;
#ifdef _WIN32
  fs::path p(fl::widen(dir));
#else
  fs::path p(dir);
#endif
  if (!fs::is_directory(p, ec)) return;
  for (fs::directory_iterator it(p, fs::directory_options::skip_permission_denied, ec), end; !ec && it != end;
       it.increment(ec)) {
#ifdef _WIN32
    std::string path = fl::narrow(it->path().wstring());
#else
    std::string path = it->path().string();
#endif
    if (it->is_directory(ec)) {
      if (depth < 4) scan_dir(path, bundled, depth + 1, out);
      continue;
    }
    std::string ext = fl::extension_of(path);
    if (ext == "ttf" || ext == "otf" || ext == "ttc" || ext == "otc") scan_file(path, bundled, out);
  }
}

std::vector<std::string> split_dirs(const std::string& s) {
  std::vector<std::string> v;
  std::string cur;
  for (char c : s) {
#ifdef _WIN32
    if (c == ';') {
#else
    if (c == ':' || c == ';') {
#endif
      if (!cur.empty()) v.push_back(cur);
      cur.clear();
    } else {
      cur += c;
    }
  }
  if (!cur.empty()) v.push_back(cur);
  return v;
}

}  // namespace

const std::vector<FaceInfo>& font_index() {
  static std::once_flag once;
  static std::vector<FaceInfo> idx;
  std::call_once(once, [] {
    scan_dir(fl::join(fl::exe_dir(), "fonts"), true, 0, idx);
    if (const char* extra = std::getenv("FILUME_FONT_DIRS"))
      for (auto& d : split_dirs(extra)) scan_dir(d, true, 0, idx);
#ifdef _WIN32
    if (const char* w = std::getenv("WINDIR")) scan_dir(fl::join(w, "Fonts"), false, 0, idx);
    if (const char* l = std::getenv("LOCALAPPDATA")) scan_dir(fl::join(l, "Microsoft\\Windows\\Fonts"), false, 0, idx);
#else
    if (!std::getenv("FILUME_FONT_DIRS_ONLY")) {
      for (const char* d : {"/usr/share/fonts", "/usr/local/share/fonts", "/Library/Fonts", "/System/Library/Fonts"})
        scan_dir(d, false, 0, idx);
      if (const char* h = std::getenv("HOME")) {
        scan_dir(fl::join(h, ".local/share/fonts"), false, 0, idx);
        scan_dir(fl::join(h, ".fonts"), false, 0, idx);
      }
    }
#endif
  });
  return idx;
}

namespace {

// Equivalentes métricos (mesmas larguras) e genéricos.
const std::vector<std::string>& substitutes(const std::string& nfam, bool serif) {
  static const std::unordered_map<std::string, std::vector<std::string>> table = {
      {"calibri", {"carlito"}},
      {"cambria", {"caladea"}},
      {"arial", {"liberationsans", "arimo", "helvetica"}},
      {"helvetica", {"arial", "liberationsans", "arimo"}},
      {"helveticaneue", {"arial", "liberationsans"}},
      {"timesnewroman", {"liberationserif", "tinos", "times"}},
      {"times", {"timesnewroman", "liberationserif", "tinos"}},
      {"timesroman", {"timesnewroman", "liberationserif"}},
      {"couriernew", {"liberationmono", "cousine", "courier"}},
      {"courier", {"couriernew", "liberationmono", "cousine"}},
      {"carlito", {"calibri"}},
      {"liberationsans", {"arial"}},
      {"liberationserif", {"timesnewroman"}},
      {"symbol", {"symbol"}},
  };
  static const std::vector<std::string> sans = {"arial", "liberationsans", "dejavusans", "notosans", "segoeui"};
  static const std::vector<std::string> ser = {"timesnewroman", "liberationserif", "dejavuserif", "notoserif"};
  auto it = table.find(nfam);
  if (it != table.end()) return it->second;
  return serif ? ser : sans;
}

const FaceInfo* best_of(const std::string& nfam, bool bold, bool italic) {
  const FaceInfo* best = nullptr;
  int best_score = -1000;
  for (auto& f : font_index()) {
    if (!f.embeddable || norm(f.family) != nfam) continue;
    int s = 0;
    s += (f.bold == bold) ? 10 : -10;
    s += (f.italic == italic) ? 10 : -10;
    std::string ls = fl::lower(f.style);
    // evita variações (Light, Condensed…) quando há a regular
    for (const char* bad : {"light", "thin", "condensed", "narrow", "semi", "demi", "medium", "black", "extra", "ultra"})
      if (ls.find(bad) != std::string::npos) s -= 3;
    if (!f.cff) s += 1;
    if (s > best_score) best_score = s, best = &f;
  }
  return best;
}

}  // namespace

const FaceInfo* find_face(const std::string& family, bool bold, bool italic, bool serif, bool* substituted) {
  if (substituted) *substituted = false;
  std::string nf = norm(family);
  if (const FaceInfo* f = best_of(nf, bold, italic)) return f;
  if (substituted) *substituted = true;
  for (auto& alt : substitutes(nf, serif))
    if (const FaceInfo* f = best_of(alt, bold, italic)) return f;
  for (auto& alt : substitutes("", serif))
    if (const FaceInfo* f = best_of(alt, bold, italic)) return f;
  // qualquer fonte embutível
  for (auto& f : font_index())
    if (f.embeddable && !f.cff) return &f;
  return nullptr;
}

void family_of(const std::string& basefont, std::string& family, bool& bold, bool& italic) {
  std::string b = basefont;
  if (b.size() > 7 && b[6] == '+') b = b.substr(7);
  // nome PostScript igual ao de uma fonte instalada
  std::string nb = norm(b);
  for (auto& f : font_index())
    if (!f.psname.empty() && norm(f.psname) == nb) {
      family = f.family;
      bold = f.bold;
      italic = f.italic;
      return;
    }
  std::string base = b, style;
  size_t cut = b.find_first_of(",-");
  if (cut != std::string::npos) base = b.substr(0, cut), style = b.substr(cut + 1);
  std::string lb = fl::lower(b);
  bold = lb.find("bold") != std::string::npos || lb.find("black") != std::string::npos ||
         lb.find("heavy") != std::string::npos || lb.find("semibold") != std::string::npos;
  italic = lb.find("italic") != std::string::npos || lb.find("oblique") != std::string::npos;
  for (const char* suf : {"PSMT", "MT", "PS"}) {
    size_t n = std::strlen(suf);
    if (base.size() > n && base.compare(base.size() - n, n, suf) == 0) {
      base = base.substr(0, base.size() - n);
      break;
    }
  }
  // "TimesNewRoman" -> "Times New Roman"
  std::string out;
  for (size_t i = 0; i < base.size(); ++i) {
    char c = base[i];
    if (i > 0 && std::isupper((unsigned char)c) && std::islower((unsigned char)base[i - 1])) out += ' ';
    out += c;
  }
  family = out.empty() ? b : out;
  // família instalada com o mesmo nome sem espaços
  std::string nf = norm(family);
  for (auto& f : font_index())
    if (norm(f.family) == nf) {
      family = f.family;
      break;
    }
}

// ------------------------------------------------------------------ HarfBuzz

struct Shaper {
  std::vector<uint8_t> data;
  hb_blob_t* blob = nullptr;
  hb_face_t* face = nullptr;
  hb_font_t* font = nullptr;
  unsigned upem = 1000;
  ~Shaper() {
    if (font) hb_font_destroy(font);
    if (face) hb_face_destroy(face);
    if (blob) hb_blob_destroy(blob);
  }
};

std::shared_ptr<Shaper> load_shaper(const FaceInfo& f) {
  auto s = std::make_shared<Shaper>();
  if (!fl::read_file(f.path, s->data, (size_t)256 << 20) || s->data.empty()) return nullptr;
  s->blob = hb_blob_create((const char*)s->data.data(), (unsigned)s->data.size(), HB_MEMORY_MODE_READONLY, nullptr,
                           nullptr);
  s->face = hb_face_create(s->blob, (unsigned)f.index);
  if (!s->face || hb_face_get_glyph_count(s->face) == 0) return nullptr;
  s->upem = std::max(16u, hb_face_get_upem(s->face));
  s->font = hb_font_create(s->face);
  hb_font_set_scale(s->font, (int)s->upem, (int)s->upem);
  return s;
}

bool shape(Shaper& s, const std::u32string& text, std::vector<ShapedGlyph>& out, char32_t* missing) {
  out.clear();
  if (text.empty()) return true;
  hb_buffer_t* buf = hb_buffer_create();
  hb_buffer_add_utf32(buf, (const uint32_t*)text.data(), (int)text.size(), 0, (int)text.size());
  hb_buffer_guess_segment_properties(buf);
  // a ordem visual é decidida depois (bidi, por caractere); aqui só importam os
  // glifos e avanços: escrita da direita para a esquerda é moldada em RTL
  bool rtl = false;
  for (char32_t c : text)
    if ((c >= 0x0590 && c <= 0x08FF) || (c >= 0xFB1D && c <= 0xFDFF) || (c >= 0xFE70 && c <= 0xFEFF)) rtl = true;
  hb_buffer_set_direction(buf, rtl ? HB_DIRECTION_RTL : HB_DIRECTION_LTR);
  hb_buffer_set_cluster_level(buf, HB_BUFFER_CLUSTER_LEVEL_MONOTONE_CHARACTERS);
  static const char* feats[] = {"-liga", "-clig", "-dlig", "-hlig", "-rlig"};
  hb_feature_t fv[5];
  int nf = 0;
  // árabe e outras escritas que juntam letras precisam das ligaduras obrigatórias
  bool joining = false;
  for (char32_t c : text) joining = joining || (c >= 0x0600 && c <= 0x08FF) || (c >= 0x0700 && c <= 0x074F);
  for (const char* f : feats)
    if (!(joining && (std::string(f) == "-rlig" || std::string(f) == "-liga")) && hb_feature_from_string(f, -1, &fv[nf])) ++nf;
  hb_shape(s.font, buf, fv, (unsigned)nf);
  unsigned n = 0;
  hb_glyph_info_t* info = hb_buffer_get_glyph_infos(buf, &n);
  hb_glyph_position_t* pos = hb_buffer_get_glyph_positions(buf, &n);
  bool ok = true;
  double k = 1000.0 / s.upem;
  for (unsigned i = 0; i < n; ++i) {
    ShapedGlyph g;
    g.gid = info[i].codepoint;
    g.cluster = info[i].cluster;
    g.adv = pos[i].x_advance * k;
    g.dx = pos[i].x_offset * k;
    g.dy = pos[i].y_offset * k;
    char32_t ch = g.cluster < text.size() ? text[g.cluster] : 0;
    if (g.gid == 0 && ch >= 0x20 && ch != 0xA0 && ch != 0xAD) {
      ok = false;
      if (missing && !*missing) *missing = ch;
    }
    out.push_back(g);
  }
  hb_buffer_destroy(buf);
  return ok;
}

double shaper_width(Shaper& s, uint32_t gid) { return hb_font_get_glyph_h_advance(s.font, gid) * 1000.0 / s.upem; }

uint32_t shaper_glyph_count(Shaper& s) { return hb_face_get_glyph_count(s.face); }

bool shaper_has(Shaper& s, char32_t c) {
  hb_codepoint_t g = 0;
  return hb_font_get_nominal_glyph(s.font, c, &g) && g != 0;
}

std::string shaper_psname(Shaper& s) {
  char buf[128];
  unsigned n = sizeof buf;
  if (hb_ot_name_get_utf8(s.face, HB_OT_NAME_ID_POSTSCRIPT_NAME, HB_LANGUAGE_INVALID, &n, buf) == 0) return {};
  return std::string(buf);
}

void shaper_metrics(Shaper& s, double& ascent, double& descent, double& line_gap, double& underline_pos,
                    double& underline_thick) {
  hb_font_extents_t e{};
  hb_font_get_h_extents(s.font, &e);
  double k = 1000.0 / s.upem;
  ascent = e.ascender * k;
  descent = e.descender * k;
  line_gap = e.line_gap * k;
  hb_position_t p = 0;
  underline_pos = hb_ot_metrics_get_position(s.font, HB_OT_METRICS_TAG_UNDERLINE_OFFSET, &p) ? p * k : -100;
  underline_thick = hb_ot_metrics_get_position(s.font, HB_OT_METRICS_TAG_UNDERLINE_SIZE, &p) && p > 0 ? p * k : 50;
}

std::string subset_font(Shaper& s, const std::set<uint32_t>& gids) {
  hb_subset_input_t* in = hb_subset_input_create_or_fail();
  if (!in) return {};
  hb_set_t* gs = hb_subset_input_glyph_set(in);
  hb_set_add(gs, 0);
  for (uint32_t g : gids) hb_set_add(gs, g);
  hb_set_clear(hb_subset_input_unicode_set(in));
  hb_subset_input_set_flags(in, HB_SUBSET_FLAGS_RETAIN_GIDS | HB_SUBSET_FLAGS_NO_LAYOUT_CLOSURE);
  hb_set_t* drop = hb_subset_input_set(in, HB_SUBSET_SETS_DROP_TABLE_TAG);
  for (const char* t : {"GSUB", "GPOS", "GDEF", "BASE", "JSTF", "MATH", "kern", "DSIG", "vhea", "vmtx", "VORG"})
    hb_set_add(drop, HB_TAG(t[0], t[1], t[2], t[3]));
  hb_face_t* out = hb_subset_or_fail(s.face, in);
  hb_subset_input_destroy(in);
  if (!out) return {};
  hb_blob_t* b = hb_face_reference_blob(out);
  unsigned len = 0;
  const char* d = hb_blob_get_data(b, &len);
  std::string r(d ? d : "", len);
  hb_blob_destroy(b);
  hb_face_destroy(out);
  return r;
}

std::string full_font_bytes(Shaper& s) { return std::string((const char*)s.data.data(), s.data.size()); }

}  // namespace fl::edit
