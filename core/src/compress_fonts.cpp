// Compressão de PDF: subconjunto das fontes TrueType/OpenType embutidas.
//
// Muitos geradores embutem a fonte INTEIRA (centenas de KB a vários MB por fonte,
// principalmente CJK). O Ghostscript (Free PDF Compressor, "Reduzir tamanho" de
// vários apps) refaz essas fontes só com os glifos usados; é daí que vem a maior
// parte do ganho em PDFs de texto. Aqui fazemos o mesmo com o HarfBuzz, sem mexer
// em mais nada da fonte:
//
//  - os números e a contagem de glifos são mantidos (RETAIN_GIDS + último glifo): as
//    tabelas cmap e post seguem intactas e o PDF continua apontando para os
//    mesmos glifos, larguras e CIDToGIDMap;
//  - fonte simples (1 byte por código): mantém todo glifo alcançável por QUALQUER
//    um dos 256 códigos, por todos os caminhos que os leitores usam (cmap (1,0),
//    (3,0) com e sem 0xF000, (3,1) pelo nome via Encoding/Differences e AGL,
//    nomes da tabela post, código = glifo). Não depende de ler o conteúdo;
//  - fonte composta (Type0 Identity-H/V + CIDFontType2/OpenType): lê todo o
//    conteúdo (páginas, formulários, aparências de anotações, padrões, glifos
//    Type3) e guarda os CIDs mostrados. Se a fonte aparece em algum lugar que não
//    foi lido (ex.: /DR de formulários, que o leitor usa para redesenhar campos),
//    ou se algum conteúdo não pôde ser lido, a fonte fica inteira;
//  - só troca a fonte se o resultado for pelo menos 10% menor.
#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <tuple>
#include <map>
#include <set>
#include <string>
#include <unordered_map>
#include <vector>

#include <harfbuzz/hb-ot.h>
#include <harfbuzz/hb-subset.h>
#include <harfbuzz/hb.h>

#include <qpdf/Buffer.hh>
#include <qpdf/QPDF.hh>
#include <qpdf/QPDFObjectHandle.hh>
#include <qpdf/QPDFPageDocumentHelper.hh>
#include <qpdf/QPDFPageObjectHelper.hh>

#include "agl.hpp"
#include "base14.hpp"

using QH = QPDFObjectHandle;

namespace {

bool dbg() {
  static const bool on = [] {
    const char* e = std::getenv("FILUME_COMPRESS_DEBUG");
    return e && *e && *e != '0';
  }();
  return on;
}
#define FDBG(...) \
  do {            \
    if (dbg()) std::fprintf(stderr, __VA_ARGS__); \
  } while (0)

bool is_name(QH o, const char* n) { return o.isName() && o.getName() == n; }

// ------------------------------------------------------------ cmap (formatos 0, 4, 6, 12)

uint16_t be16(const uint8_t* p) { return (uint16_t)(p[0] << 8 | p[1]); }
uint32_t be32(const uint8_t* p) { return (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 | (uint32_t)p[2] << 8 | p[3]; }

struct Cmap {
  struct Sub {
    int pid, eid;
    const uint8_t* p;
    size_t n;
  };
  std::vector<Sub> subs;
  hb_blob_t* blob = nullptr;

  explicit Cmap(hb_face_t* face) {
    blob = hb_face_reference_table(face, HB_TAG('c', 'm', 'a', 'p'));
    unsigned len = 0;
    const uint8_t* d = reinterpret_cast<const uint8_t*>(hb_blob_get_data(blob, &len));
    if (!d || len < 4) return;
    int n = be16(d + 2);
    for (int i = 0; i < n && 4 + 8 * (size_t)i + 8 <= len; ++i) {
      const uint8_t* r = d + 4 + 8 * i;
      uint32_t off = be32(r + 4);
      if (off + 4 > len) continue;
      subs.push_back({be16(r), be16(r + 2), d + off, len - off});
    }
  }
  ~Cmap() { hb_blob_destroy(blob); }
  Cmap(const Cmap&) = delete;
  Cmap& operator=(const Cmap&) = delete;

  static uint32_t lookup(const Sub& s, uint32_t c) {
    const uint8_t* p = s.p;
    size_t n = s.n;
    int fmt = be16(p);
    if (fmt == 0) {
      if (c < 256 && 6 + c < n) return p[6 + c];
    } else if (fmt == 4) {
      if (c > 0xFFFF || n < 14) return 0;
      int segs = be16(p + 6) / 2;
      size_t ends = 14, starts = ends + 2 * segs + 2, deltas = starts + 2 * segs, ranges = deltas + 2 * segs;
      if (ranges + 2 * (size_t)segs > n) return 0;
      for (int i = 0; i < segs; ++i) {
        uint16_t end = be16(p + ends + 2 * i);
        if (c > end) continue;
        uint16_t start = be16(p + starts + 2 * i);
        if (c < start) return 0;
        uint16_t delta = be16(p + deltas + 2 * i), ro = be16(p + ranges + 2 * i);
        if (!ro) return (uint16_t)(c + delta);
        size_t at = ranges + 2 * i + ro + 2 * (c - start);
        if (at + 2 > n) return 0;
        uint16_t g = be16(p + at);
        return g ? (uint16_t)(g + delta) : 0;
      }
    } else if (fmt == 6) {
      if (n < 10) return 0;
      uint16_t first = be16(p + 6), cnt = be16(p + 8);
      if (c >= first && c < (uint32_t)first + cnt && 10 + 2 * (size_t)(c - first) + 2 <= n)
        return be16(p + 10 + 2 * (c - first));
    } else if (fmt == 12) {
      if (n < 16) return 0;
      uint32_t groups = be32(p + 12);
      for (uint32_t i = 0; i < groups && 16 + 12 * (size_t)i + 12 <= n; ++i) {
        const uint8_t* g = p + 16 + 12 * i;
        uint32_t a = be32(g), b = be32(g + 4);
        if (c >= a && c <= b) return be32(g + 8) + (c - a);
      }
    }
    return 0;
  }
};

// nome de glifo → Unicode (AGL, uniXXXX, uXXXX[XX])
uint32_t name_to_unicode(const std::string& n) {
  static const std::unordered_map<std::string, uint32_t> agl = [] {
    std::unordered_map<std::string, uint32_t> m;
    for (int i = 0; i < fl::agl::kCount; ++i) m.emplace(fl::agl::kList[i].name, fl::agl::kList[i].uv);
    return m;
  }();
  auto it = agl.find(n);
  if (it != agl.end()) return it->second;
  auto hex = [](const std::string& s, size_t from, size_t len) -> uint32_t {
    if (s.size() != from + len) return 0;
    uint32_t v = 0;
    for (size_t i = from; i < s.size(); ++i) {
      char ch = s[i];
      int d = ch >= '0' && ch <= '9' ? ch - '0' : ch >= 'A' && ch <= 'F' ? ch - 'A' + 10 : -1;
      if (d < 0) return 0;
      v = v * 16 + d;
    }
    return v;
  };
  if (n.rfind("uni", 0) == 0) return hex(n, 3, 4);
  if (n.size() >= 5 && n[0] == 'u') {
    uint32_t v = hex(n, 1, n.size() - 1);
    if (n.size() <= 7) return v;
  }
  return 0;
}

// nomes "g123", "glyph123", "index123", "cid123": vários leitores tratam como número de glifo
int numeric_glyph_name(const std::string& n) {
  for (const char* pre : {"glyph", "index", "cid", "g"}) {
    size_t k = std::strlen(pre);
    if (n.size() > k && n.size() <= k + 5 && n.compare(0, k, pre) == 0 &&
        std::all_of(n.begin() + k, n.end(), [](char c) { return c >= '0' && c <= '9'; }))
      return std::stoi(n.substr(k));
  }
  return -1;
}

// ------------------------------------------------------------ fonte embutida

struct FontFile {
  QH stream;
  bool opentype = false;  // FontFile3 /OpenType (senão FontFile2)
  std::set<uint32_t> gids;
  std::vector<QH> simple_fonts;  // fontes simples que usam este arquivo
  bool unsafe = false;
  bool has_cid = false;
  // códigos mostrados por cada fonte simples; simple_all = alguma aparece em
  // lugar não lido (ex.: /DR de formulários) e precisa dos 256 códigos
  std::vector<std::pair<QH, std::set<int>>> simple_codes;
  bool simple_all = false;
  std::set<int>& codes_of(QH font) {
    for (auto& [f, c] : simple_codes)
      if (f.isSameObjectAs(font)) return c;
    simple_codes.push_back({font, {}});
    return simple_codes.back().second;
  }
  // fontes CID (descendentes) que usam este arquivo e os CIDs que cada uma mostra
  std::vector<std::pair<QH, std::set<uint32_t>>> cids;
  std::set<uint32_t>& cids_of(QH desc) {
    for (auto& [d, c] : cids)
      if (d.isSameObjectAs(desc)) return c;
    cids.push_back({desc, {}});
    return cids.back().second;
  }
};

// Arquivo de fonte TrueType/OpenType de um descritor (ou null).
QH font_program(QH desc, bool& opentype) {
  opentype = false;
  if (!desc.isDictionary()) return QH::newNull();
  QH f2 = desc.getKey("/FontFile2");
  if (f2.isStream()) return f2;
  QH f3 = desc.getKey("/FontFile3");
  if (f3.isStream() && is_name(f3.getDict().getKey("/Subtype"), "/OpenType")) {
    opentype = true;
    return f3;
  }
  return QH::newNull();
}

class Subsetter : public QH::ParserCallbacks {
 public:
  explicit Subsetter(QPDF& pdf) : pdf_(pdf) {}

  int run(int64_t& saved) {
    saved = 0;
    // 1) lê todo o conteúdo que desenha alguma coisa
    for (auto& page : QPDFPageDocumentHelper(pdf_).getAllPages()) {
      QH res = page.getAttribute("/Resources", false);
      QH contents = page.getObjectHandle().getKey("/Contents");
      if (contents.isStream() || contents.isArray()) walk(contents, res, QH::newNull());
      else note_resources(res);
      QH annots = page.getObjectHandle().getKey("/Annots");
      if (annots.isArray())
        for (int i = 0; i < annots.getArrayNItems(); ++i) walk_appearance(annots.getArrayItem(i));
    }
    // 2) acha todas as fontes do arquivo; as que estão em recursos não lidos ficam inteiras
    std::set<QPDFObjGen> visited;
    for (QH& obj : pdf_.getAllObjects()) scan(obj.isStream() ? obj.getDict() : obj, visited, 0);
    // 3) refaz cada arquivo de fonte
    int changed = 0;
    FDBG("fontes: %zu arquivos, conteúdo %s\n", files_.size(), broken_ ? "com falhas" : "ok");
    for (auto& [og, ff] : files_) {
      FDBG("fonte %d: %s%s, %zu glifos usados (CID), %zu fontes simples\n", og.getObj(),
           ff.unsafe ? "insegura " : "", ff.has_cid ? "composta" : "simples", ff.gids.size(), ff.simple_fonts.size());
      if (ff.unsafe || (ff.has_cid && broken_)) continue;
      int64_t before = 0;
      if (subset(ff, before)) {
        changed++;
        saved += before;
      }
    }
    return changed;
  }

  void handleObject(QH obj) override {
    Frame& f = frames_.back();
    if (!obj.isOperator()) {
      if (f.operands.size() < 32) f.operands.push_back(obj);
      return;
    }
    std::string op = obj.getOperatorValue();
    auto& ops = f.operands;
    if (op == "q") {
      f.font_stack.push_back(f.font_stack.back());
    } else if (op == "Q") {
      if (f.font_stack.size() > 1) f.font_stack.pop_back();
    } else if (op == "Tf" && ops.size() == 2 && ops[0].isName()) {
      f.font_stack.back() = lookup(f.resources, "/Font", ops[0].getName());
      if (f.font_stack.back().isNull()) broken_ = true;  // fonte sumida: não arrisca
    } else if ((op == "Tj" || op == "'") && !ops.empty() && ops.back().isString()) {
      show(ops.back().getStringValue());
    } else if (op == "\"" && ops.size() == 3 && ops[2].isString()) {
      show(ops[2].getStringValue());
    } else if (op == "TJ" && ops.size() == 1 && ops[0].isArray()) {
      for (int i = 0; i < ops[0].getArrayNItems(); ++i) {
        QH it = ops[0].getArrayItem(i);
        if (it.isString()) show(it.getStringValue());
      }
    } else if (op == "Do" && ops.size() == 1 && ops[0].isName()) {
      QH x = lookup(f.resources, "/XObject", ops[0].getName());
      if (x.isStream() && is_name(x.getDict().getKey("/Subtype"), "/Form")) {
        QH r = x.getDict().getKey("/Resources");
        walk(x, r.isDictionary() ? r : f.resources, f.font_stack.back());
      }
    } else if (op == "gs" && ops.size() == 1 && ops[0].isName()) {
      QH g = lookup(f.resources, "/ExtGState", ops[0].getName());
      if (g.isDictionary() && g.getKey("/Font").isArray() && g.getKey("/Font").getArrayNItems() >= 1)
        f.font_stack.back() = g.getKey("/Font").getArrayItem(0);
    }
    ops.clear();
  }
  void handleEOF() override {}

 private:
  struct Frame {
    QH resources;
    std::vector<QH> font_stack;
    std::vector<QH> operands;
  };

  static QH lookup(QH res, const char* cat, const std::string& name) {
    if (!res.isDictionary()) return QH::newNull();
    QH d = res.getKey(cat);
    if (!d.isDictionary()) return QH::newNull();
    return d.getKey(name);
  }

  bool active(QH x) {
    for (auto& a : active_)
      if (a.isSameObjectAs(x)) return true;
    return false;
  }

  void note_resources(QH res) {
    if (!res.isDictionary()) return;
    // cada dicionário de recursos uma vez só: glifos Type3 sem /Resources próprios
    // herdam os da página, que contêm a própria fonte Type3 (recursão sem fim)
    for (auto& r : noted_res_)
      if (r.isSameObjectAs(res)) return;
    noted_res_.push_back(res);
    QH fonts = res.getKey("/Font");
    if (fonts.isDictionary()) {
      bool seen = false;
      for (auto& w : walked_font_dicts_)
        if (w.isSameObjectAs(fonts)) seen = true;
      if (!seen) walked_font_dicts_.push_back(fonts);
      // glifos Type3 também desenham com outras fontes
      for (auto& k : fonts.getKeys()) {
        QH ft = fonts.getKey(k);
        if (!ft.isDictionary() || !is_name(ft.getKey("/Subtype"), "/Type3")) continue;
        QH procs = ft.getKey("/CharProcs");
        QH r = ft.getKey("/Resources");
        if (procs.isDictionary())
          for (auto& g : procs.getKeys()) walk(procs.getKey(g), r.isDictionary() ? r : res, QH::newNull());
      }
    }
    // padrões de ladrilho têm conteúdo próprio
    QH pats = res.getKey("/Pattern");
    if (pats.isDictionary())
      for (auto& k : pats.getKeys()) {
        QH p = pats.getKey(k);
        if (p.isStream()) {
          QH r = p.getDict().getKey("/Resources");
          walk(p, r.isDictionary() ? r : QH::newNull(), QH::newNull());
        }
      }
  }

  void walk(QH contents, QH res, QH font) {
    if (active_.size() > 16) {
      broken_ = true;
      return;
    }
    if (contents.isStream()) {
      if (active(contents)) return;  // recursão
      // um mesmo formulário desenhado de novo no mesmo contexto não muda nada
      if (contents.isIndirect() && (res.isNull() || res.isIndirect()) && (font.isNull() || font.isIndirect())) {
        auto key = std::make_tuple(contents.getObjGen(), res.isNull() ? QPDFObjGen() : res.getObjGen(),
                                   font.isNull() ? QPDFObjGen() : font.getObjGen());
        if (!done_.insert(key).second) return;
      }
    }
    walk_count_++;
    note_resources(res);
    Frame f;
    f.resources = res;
    f.font_stack.push_back(font);
    frames_.push_back(f);
    if (contents.isStream()) active_.push_back(contents);
    try {
      QH::parseContentStream(contents, this);
    } catch (std::exception&) {
      broken_ = true;
    }
    if (contents.isStream()) active_.pop_back();
    frames_.pop_back();
  }

  void walk_appearance(QH annot) {
    if (!annot.isDictionary()) return;
    QH ap = annot.getKey("/AP");
    if (!ap.isDictionary()) return;
    for (const char* k : {"/N", "/R", "/D"}) {
      QH a = ap.getKey(k);
      auto one = [&](QH s) {
        if (!s.isStream()) return;
        QH r = s.getDict().getKey("/Resources");
        walk(s, r.isDictionary() ? r : QH::newNull(), QH::newNull());
      };
      if (a.isStream())
        one(a);
      else if (a.isDictionary())
        for (auto& st : a.getKeys()) one(a.getKey(st));
    }
  }

  // Fonte composta com CMap identidade e glifos TrueType/OpenType: anota os glifos.
  void show(const std::string& s) {
    QH font = frames_.back().font_stack.back();
    if (!font.isDictionary()) {
      if (!s.empty()) broken_ = true;  // texto sem fonte definida aqui
      return;
    }
    if (!is_name(font.getKey("/Subtype"), "/Type0")) {
      if (!is_simple(font)) return;
      bool ot = false;
      QH prog = font_program(font.getKey("/FontDescriptor"), ot);
      if (!prog.isStream()) return;
      auto& used = file_for(prog, ot).codes_of(font);
      for (unsigned char c : s) used.insert(c);
      return;
    }
    FontFile* ff = cid_file(font);
    if (!ff) return;
    QH desc = font.getKey("/DescendantFonts").getArrayItem(0);
    auto& used = ff->cids_of(desc);
    for (size_t i = 0; i + 1 < s.size(); i += 2) {
      uint32_t cid = (uint8_t)s[i] << 8 | (uint8_t)s[i + 1];
      int64_t gid = old_gid(desc, cid);
      if (gid < 0) {
        ff->unsafe = true;
        return;
      }
      used.insert(cid);
      ff->gids.insert((uint32_t)gid);
    }
  }

  // Glifo de um CID pelo /CIDToGIDMap atual (-1 = mapa ilegível).
  int64_t old_gid(QH desc, uint32_t cid) {
    QH map = desc.getKey("/CIDToGIDMap");
    if (!map.isStream()) return cid;
    auto it = cid_maps_.find(map.getObjGen());
    if (it == cid_maps_.end()) {
      try {
        it = cid_maps_.emplace(map.getObjGen(), map.getStreamData(qpdf_dl_generalized)).first;
      } catch (std::exception&) {
        return -1;
      }
    }
    size_t at = 2 * (size_t)cid;
    return at + 1 < it->second->getSize() ? be16(it->second->getBuffer() + at) : 0;
  }

  // Arquivo da fonte composta, ou null se não for um caso tratado.
  FontFile* cid_file(QH font) {
    QH enc = font.getKey("/Encoding");
    QH dfs = font.getKey("/DescendantFonts");
    if (!dfs.isArray() || dfs.getArrayNItems() < 1) return nullptr;
    QH desc = dfs.getArrayItem(0);
    if (!desc.isDictionary()) return nullptr;
    bool ot = false;
    QH prog = font_program(desc.getKey("/FontDescriptor"), ot);
    if (!prog.isStream()) return nullptr;
    FontFile& ff = file_for(prog, ot);
    ff.has_cid = true;
    ff.cids_of(desc);
    bool ok = (is_name(enc, "/Identity-H") || is_name(enc, "/Identity-V"));
    if (is_name(desc.getKey("/Subtype"), "/CIDFontType2")) {
      QH map = desc.getKey("/CIDToGIDMap");
      if (!(map.isNull() || is_name(map, "/Identity") || map.isStream())) ok = false;
    } else {  // CIDFontType0 (CFF): CID→glifo passa pelo charset da CFF; não arrisca
      ok = false;
    }
    if (!ok) ff.unsafe = true;
    return &ff;
  }

  FontFile& file_for(QH prog, bool ot) {
    FontFile& ff = files_[prog.getObjGen()];
    if (!ff.stream.isInitialized()) {
      ff.stream = prog;
      ff.opentype = ot;
    }
    return ff;
  }

  // Varre um objeto (e seus filhos diretos) atrás de dicionários de fontes.
  void scan(QH h, std::set<QPDFObjGen>& visited, int depth) {
    if (depth > 24) return;
    if (h.isArray()) {
      for (int i = 0; i < h.getArrayNItems(); ++i) {
        QH it = h.getArrayItem(i);
        if (!it.isIndirect()) scan(it, visited, depth + 1);
      }
      return;
    }
    if (!h.isDictionary()) return;
    for (auto& k : h.getKeys()) {
      QH v = h.getKey(k);
      if (k == "/Font" && v.isDictionary() && !is_name(h.getKey("/Type"), "/FontDescriptor")) {
        bool walked = false;
        for (auto& w : walked_font_dicts_)
          if (w.isSameObjectAs(v)) walked = true;
        for (auto& fk : v.getKeys()) classify(v.getKey(fk), walked);
      } else if (k == "/Font" && v.isArray() && v.getArrayNItems() >= 1) {
        classify(v.getArrayItem(0), false);  // ExtGState
      }
      if (!v.isIndirect()) scan(v, visited, depth + 1);
    }
    // fontes soltas (fora de qualquer /Resources): ficam como estão
    if (is_name(h.getKey("/Type"), "/Font")) classify(h, true, /*only_simple=*/true);
  }

  static bool is_simple(QH font) {
    return is_name(font.getKey("/Subtype"), "/TrueType") || is_name(font.getKey("/Subtype"), "/Type1") ||
           is_name(font.getKey("/Subtype"), "/MMType1");
  }

  void classify(QH font, bool walked, bool only_simple = false) {
    if (!font.isDictionary()) return;
    if (is_name(font.getKey("/Subtype"), "/Type0")) {
      if (only_simple) return;
      FontFile* ff = cid_file(font);
      if (ff && !walked) ff->unsafe = true;
      return;
    }
    if (!is_simple(font)) return;
    bool ot = false;
    QH prog = font_program(font.getKey("/FontDescriptor"), ot);
    if (!prog.isStream()) return;
    FontFile& ff = file_for(prog, ot);
    if (!walked) ff.simple_all = true;
    for (auto& s : ff.simple_fonts)
      if (s.isSameObjectAs(font)) return;
    ff.simple_fonts.push_back(font);
  }

  // Glifos que um leitor pode escolher para os códigos 0–255 de uma fonte simples.
  void simple_glyphs(QH font, const std::set<int>* only, hb_font_t* hbf, Cmap& cm, unsigned nglyphs,
                     std::set<uint32_t>& out) {
    std::vector<std::string> names[256];
    QH enc = font.getKey("/Encoding");
    QH base = enc.isDictionary() ? enc.getKey("/BaseEncoding") : enc;
    auto add_base = [&](int idx) {
      for (int c = 0; c < 256; ++c) {
        uint16_t n = fl::base14::kEncodings[idx][c];
        if (n != 0xFFFF) names[c].push_back(fl::base14::kGlyphNames[n]);
      }
    };
    if (is_name(base, "/WinAnsiEncoding")) add_base(1);
    else if (is_name(base, "/MacRomanEncoding")) add_base(2);
    else if (is_name(base, "/StandardEncoding")) add_base(0);
    else for (int i = 0; i < 3; ++i) add_base(i);  // sem codificação declarada: todas as prováveis
    QH diffs = enc.isDictionary() ? enc.getKey("/Differences") : QH::newNull();
    if (diffs.isArray()) {
      int code = 0;
      for (int i = 0; i < diffs.getArrayNItems(); ++i) {
        QH it = diffs.getArrayItem(i);
        if (it.isInteger())
          code = (int)it.getIntValue();
        else if (it.isName()) {
          if (code >= 0 && code < 256) names[code].push_back(it.getName().substr(1));
          code++;
        }
      }
    }
    auto add = [&](uint32_t g) {
      if (g && g < nglyphs) out.insert(g);
    };
    for (uint32_t c = 0; c < 256; ++c) {
      if (only && !only->count((int)c)) continue;
      add(c);  // fontes simbólicas sem cmap: código = glifo
      for (auto& s : cm.subs) {
        add(Cmap::lookup(s, c));
        if (s.pid == 3 && s.eid == 0)
          for (uint32_t hi : {0xF000u, 0xF100u, 0xF200u}) add(Cmap::lookup(s, hi + c));
      }
      for (auto& n : names[c]) {
        hb_codepoint_t g = 0;
        if (hb_font_get_glyph_from_name(hbf, n.c_str(), (int)n.size(), &g)) add(g);
        int ng = numeric_glyph_name(n);
        if (ng >= 0) add((uint32_t)ng);
        uint32_t u = name_to_unicode(n);
        if (!u) continue;
        for (auto& s : cm.subs)
          if (s.pid == 0 || (s.pid == 3 && (s.eid == 1 || s.eid == 10))) add(Cmap::lookup(s, u));
      }
    }
  }

  bool subset(FontFile& ff, int64_t& saved) {
    std::shared_ptr<Buffer> data;
    std::shared_ptr<Buffer> raw;
    try {
      raw = ff.stream.getRawStreamData();
      data = ff.stream.getStreamData(qpdf_dl_generalized);
    } catch (std::exception& x) {
      FDBG("  não foi possível ler: %s\n", x.what());
      return false;
    }
    FDBG("  %zu B decodificados\n", data ? (size_t)data->getSize() : 0);
    if (!data || data->getSize() < 4096) return false;
    hb_blob_t* blob = hb_blob_create(reinterpret_cast<const char*>(data->getBuffer()), (unsigned)data->getSize(),
                                     HB_MEMORY_MODE_READONLY, nullptr, nullptr);
    hb_face_t* face = hb_face_create(blob, 0);
    hb_blob_destroy(blob);
    unsigned nglyphs = hb_face_get_glyph_count(face);
    FDBG("  %zu B, %u glifos\n", (size_t)data->getSize(), nglyphs);
    bool ok = false;
    if (nglyphs > 1) {
      hb_font_t* hbf = hb_font_create(face);
      Cmap cm(face);
      std::set<uint32_t> gids = ff.gids;
      // só os códigos mostrados quando todo uso da fonte foi lido; senão os 256
      bool exact = !ff.simple_all && !broken_;
      for (auto& f : ff.simple_fonts) {
        if (!exact) {
          simple_glyphs(f, nullptr, hbf, cm, nglyphs, gids);
          continue;
        }
        auto& used = ff.codes_of(f);
        if (!used.empty()) simple_glyphs(f, &used, hbf, cm, nglyphs, gids);  // vazia: a fonte não mostra texto
      }
      hb_font_destroy(hbf);
      FDBG("  %u glifos na fonte, %zu mantidos, %zu B\n", nglyphs, gids.size(), (size_t)data->getSize());
      // só vale a pena se sobrar bem menos glifos
      if (gids.size() * 10 < (size_t)nglyphs * 8) {
        // Só fontes CID (TrueType): os glifos são renumerados em sequência e o
        // /CIDToGIDMap de cada fonte passa a apontar para os novos números. Aí não
        // sobram as tabelas de 4 bytes por glifo (hmtx, vmtx, loca) nem os nomes da
        // fonte inteira. Com fontes simples no meio, os números ficam como estão.
        const bool compact = ff.simple_fonts.empty() && !ff.opentype && !ff.cids.empty();
        hb_subset_input_t* in = hb_subset_input_create_or_fail();
        if (in) {
          hb_set_t* gs = hb_subset_input_glyph_set(in);
          hb_set_add(gs, 0);
          for (uint32_t g : gids)
            if (g < nglyphs) hb_set_add(gs, g);
          hb_set_clear(hb_subset_input_unicode_set(in));
          unsigned flags = HB_SUBSET_FLAGS_NO_LAYOUT_CLOSURE | HB_SUBSET_FLAGS_NOTDEF_OUTLINE | HB_SUBSET_FLAGS_NAME_LEGACY;
          if (!compact) {
            // o último glifo mantém a contagem (maxp/hmtx/loca) igual à original:
            // a cmap segue intacta e coerente (leitores usam (1,0), (3,0) e (3,1))
            hb_set_add(gs, nglyphs - 1);
            flags |= HB_SUBSET_FLAGS_RETAIN_GIDS | HB_SUBSET_FLAGS_GLYPH_NAMES;
            hb_set_add(hb_subset_input_set(in, HB_SUBSET_SETS_NO_SUBSET_TABLE_TAG), HB_TAG('c', 'm', 'a', 'p'));
          }
          hb_subset_input_set_flags(in, flags);
          hb_set_t* drop = hb_subset_input_set(in, HB_SUBSET_SETS_DROP_TABLE_TAG);
          for (const char* t : {"GSUB", "GPOS", "GDEF", "BASE", "JSTF", "MATH", "kern", "DSIG", "morx", "mort", "kerx",
                                "feat", "trak", "LTSH", "VDMX", "hdmx", "EBDT", "EBLC", "EBSC", "CBDT", "CBLC", "sbix",
                                "SVG ", "COLR", "CPAL"})
            hb_set_add(drop, HB_TAG(t[0], t[1], t[2], t[3]));
          // todos os IDs de nome (copyright/licença seguem com a fonte)
          for (auto which : {HB_SUBSET_SETS_NAME_ID, HB_SUBSET_SETS_NAME_LANG_ID}) {
            hb_set_t* ns = hb_subset_input_set(in, which);
            hb_set_clear(ns);
            hb_set_invert(ns);
          }
          hb_subset_plan_t* plan = hb_subset_plan_create_or_fail(face, in);
          hb_subset_input_destroy(in);
          hb_face_t* out = plan ? hb_subset_plan_execute_or_fail(plan) : nullptr;
          FDBG("  subconjunto%s: %s\n", compact ? " renumerado" : "", out ? "ok" : "falhou");
          if (out) {
            hb_blob_t* b = hb_face_reference_blob(out);
            unsigned len = 0;
            const char* d = hb_blob_get_data(b, &len);
            if (d && len > 0 && (size_t)len * 10 < data->getSize() * 9) {
              if (compact) remap_cids(ff, hb_subset_plan_old_to_new_glyph_mapping(plan));
              std::string bytes(d, len);
              int64_t before = (int64_t)raw->getSize();
              ff.stream.replaceStreamData(bytes, QH::newNull(), QH::newNull());  // recompress_streams() aplica o Flate
              QH sd = ff.stream.getDict();
              if (!ff.opentype) sd.replaceKey("/Length1", QH::newInteger((long long)len));
              ok = true;
              saved = before;
            }
            hb_blob_destroy(b);
            hb_face_destroy(out);
          }
          if (plan) hb_subset_plan_destroy(plan);
        }
      }
    }
    hb_face_destroy(face);
    if (ok) drop_cidset(ff);
    return ok;
  }

  // Novo /CIDToGIDMap (CID → glifo renumerado) para cada fonte CID do arquivo.
  void remap_cids(FontFile& ff, const hb_map_t* old_to_new) {
    for (auto& [desc, used] : ff.cids) {
      uint32_t max_cid = used.empty() ? 0 : *used.rbegin();
      std::string map(2 * ((size_t)max_cid + 1), '\0');
      for (uint32_t cid : used) {
        int64_t og = old_gid(desc, cid);
        hb_codepoint_t ng = og >= 0 ? hb_map_get(old_to_new, (hb_codepoint_t)og) : HB_MAP_VALUE_INVALID;
        if (ng == HB_MAP_VALUE_INVALID) ng = 0;
        map[2 * cid] = (char)(ng >> 8);
        map[2 * cid + 1] = (char)(ng & 0xFF);
      }
      desc.replaceKey("/CIDToGIDMap", pdf_.newStream(map));
    }
  }

  // /CIDSet lista os CIDs presentes; depois do subconjunto ficaria mentindo.
  void drop_cidset(FontFile& ff) {
    for (QH& obj : pdf_.getAllObjects()) {
      if (!obj.isDictionary() || !is_name(obj.getKey("/Type"), "/FontDescriptor")) continue;
      bool ot = false;
      QH p = font_program(obj, ot);
      if (p.isStream() && p.getObjGen() == ff.stream.getObjGen()) obj.removeKey("/CIDSet");
    }
  }

  QPDF& pdf_;
  std::deque<Frame> frames_;
  std::vector<QH> active_;
  std::vector<QH> walked_font_dicts_;
  std::vector<QH> noted_res_;
  std::set<std::tuple<QPDFObjGen, QPDFObjGen, QPDFObjGen>> done_;
  size_t walk_count_ = 0;
  std::map<QPDFObjGen, FontFile> files_;
  std::map<QPDFObjGen, std::shared_ptr<Buffer>> cid_maps_;
  bool broken_ = false;
};

}  // namespace

namespace fl {
// Devolve quantos arquivos de fonte foram reduzidos.
int subset_pdf_fonts(QPDF& pdf) {
  try {
    int64_t saved = 0;
    return Subsetter(pdf).run(saved);
  } catch (std::exception&) {
    return 0;
  }
}
}  // namespace fl
