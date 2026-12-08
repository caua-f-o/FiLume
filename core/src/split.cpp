// Dividir PDF (qpdf). Reproduz as regras do PDFsam Basic / Sejda para que os
// resultados sejam os mesmos: onde cortar (após páginas, a cada N, pares,
// ímpares, marcadores de um nível, tamanho), nomes dos arquivos (prefixo e
// variáveis [CURRENTPAGE], [FILENUMBER], [BOOKMARK_NAME]…) e o que cada parte
// leva do original (marcadores relevantes, campos de formulário, links,
// propriedades do documento). Nada é rasterizado.

#include <algorithm>
#include <chrono>
#include <cmath>
#include <ctime>
#include <functional>
#include <memory>
#include <regex>
#include <cstring>
#include <stdexcept>

#include <qpdf/QPDFAcroFormDocumentHelper.hh>
#include <qpdf/QPDFExc.hh>
#include <qpdf/QPDFPageDocumentHelper.hh>
#include <qpdf/QPDFPageObjectHelper.hh>
#include <qpdf/Buffer.hh>
#include <qpdf/QPDFWriter.hh>

#include "filume_core.h"
#include "pdfx.hpp"

namespace fl {
static void sanitize_node(QPDFObjectHandle node, std::set<QPDFObjGen>& seen, int depth) {
  if (depth > 64 || !node.isDictionary()) return;
  if (node.isIndirect() && !seen.insert(node.getObjGen()).second) return;
  QPDFObjectHandle kids = node.getKey("/Kids");
  if (!kids.isArray()) return;
  std::vector<QPDFObjectHandle> keep;
  bool changed = false;
  for (int i = 0; i < kids.getArrayNItems(); ++i) {
    QPDFObjectHandle k = kids.getArrayItem(i);
    if (k.isDictionary()) {
      keep.push_back(k);
      sanitize_node(k, seen, depth + 1);
    } else {
      changed = true;
    }
  }
  if (changed) node.replaceKey("/Kids", QPDFObjectHandle::newArray(keep));
}

void sanitize_page_tree(QPDF& q) {
  try {
    std::set<QPDFObjGen> seen;
    sanitize_node(q.getRoot().getKey("/Pages"), seen, 0);
  } catch (std::exception&) {
  }
}
}  // namespace fl

namespace {

using namespace fl::pdfx;
using QH = QPDFObjectHandle;

// ------------------------------------------------------------------ nomes

bool is_blank(const std::string& s) {
  for (unsigned char c : s)
    if (!std::isspace(c)) return false;
  return true;
}

void replace_all(std::string& s, const std::string& from, const std::string& to) {
  if (from.empty()) return;
  size_t pos = 0;
  while ((pos = s.find(from, pos)) != std::string::npos) {
    s.replace(pos, from.size(), to);
    pos += to.size();
  }
}

std::string strip_ext(const std::string& name) {
  size_t d = name.find_last_of('.');
  return d != std::string::npos && d >= 1 ? name.substr(0, d) : name;
}

std::string trim(const std::string& s) {
  size_t a = 0, b = s.size();
  while (a < b && (unsigned char)s[a] <= ' ') ++a;
  while (b > a && (unsigned char)s[b - 1] <= ' ') --b;
  return s.substr(a, b - a);
}

// [NOME###-5]: número com zeros à esquerda (um por '#') e deslocamento.
bool replace_number(std::string& s, const char* key, long long value) {
  std::regex re(std::string("\\[") + key + "(#*)(-?[0-9]*)\\]");
  std::string out;
  bool found = false;
  auto begin = std::sregex_iterator(s.begin(), s.end(), re);
  size_t last = 0;
  for (auto it = begin; it != std::sregex_iterator(); ++it) {
    found = true;
    const auto& m = *it;
    long long n = value;
    std::string off = m[2].str();
    if (!off.empty() && off != "-") n += std::stoll(off);
    size_t width = m[1].str().size();
    std::string digits = std::to_string(n < 0 ? -n : n);
    if (digits.size() < width) digits.insert(0, width - digits.size(), '0');
    out += s.substr(last, (size_t)m.position(0) - last);
    out += (n < 0 ? "-" : "") + digits;
    last = (size_t)(m.position(0) + m.length(0));
  }
  if (!found) return false;
  out += s.substr(last);
  s = out;
  return true;
}

// Remove do marcador os caracteres que não podem ir num nome de arquivo.
std::string clean_bookmark(const std::string& b, bool strict) {
  std::string r;
  for (unsigned char c : b) {
    if (strict) {
      if (std::isalnum(c) || c == '_' || c == ' ') r += (char)c;
    } else {
      if (c < 0x20 || c == 0x7f || std::string("\\/:*?\"<>|").find((char)c) != std::string::npos) continue;
      r += (char)c;
    }
  }
  return r;
}

std::string timestamp() {
  auto now = std::chrono::system_clock::now();
  std::time_t t = std::chrono::system_clock::to_time_t(now);
  std::tm tm{};
#ifdef _WIN32
  localtime_s(&tm, &t);
#else
  localtime_r(&t, &tm);
#endif
  char buf[32];
  std::strftime(buf, sizeof buf, "%Y%m%d_%H%M%S", &tm);
  long long cs = std::chrono::duration_cast<std::chrono::milliseconds>(now.time_since_epoch()).count() % 1000 / 10;
  char tail[8];
  std::snprintf(tail, sizeof tail, "%02lld", cs);
  return std::string(buf) + tail;
}

std::string safe_filename(std::string s) {
  std::string r;
  for (unsigned char c : s) {
    if (c == '\t' || c == '\n' || c == '\r' || c == '\f' || c == '\v') c = ' ';
    if (c == 0 || std::string("\\/:*?\"<>|").find((char)c) != std::string::npos) continue;
    r += (char)c;
  }
  return trim(r);
}

// Nome curto o bastante para o sistema de arquivos (255 caracteres no
// Windows/macOS, 254 bytes nos demais), cortando o nome antes da extensão.
std::string shorten(const std::string& name) {
  auto too_long = [](const std::string& s) {
#if defined(_WIN32) || defined(__APPLE__)
    size_t units = 0;
    for (size_t i = 0; i < s.size(); ++i) {
      unsigned char c = (unsigned char)s[i];
      if ((c & 0xC0) == 0x80) continue;
      units += c >= 0xF0 ? 2 : 1;  // fora do BMP = par substituto
    }
    return units > 255;
#else
    return s.size() > 254;
#endif
  };
  if (!too_long(name)) return name;
  size_t d = name.find_last_of('.');
  std::string ext = d == std::string::npos ? "" : name.substr(d);
  std::string base = d == std::string::npos ? name : name.substr(0, d);
  while (!base.empty() && too_long(base + ext)) {
    base.pop_back();
    while (!base.empty() && ((unsigned char)base.back() & 0xC0) == 0x80) base.pop_back();
    if (!base.empty() && (unsigned char)base.back() >= 0xC0) base.pop_back();
  }
  return base + ext;
}

// Mesma sequência de processadores do NameGenerator do Sejda.
std::string generate_name(const std::string& pattern, const std::string& original, int page, int file_number,
                          const std::string* bookmark) {
  std::string orig = strip_ext(original);
  std::string p = pattern;
  bool unique = false;
  // ordem 0
  if (p.find("[BASENAME]") != std::string::npos && !is_blank(orig)) replace_all(p, "[BASENAME]", orig);
  for (int strict = 0; strict < 2; ++strict) {
    const char* tok = strict ? "[BOOKMARK_NAME_STRICT]" : "[BOOKMARK_NAME]";
    if (p.find(tok) == std::string::npos) continue;
    std::string b = bookmark ? clean_bookmark(*bookmark, strict) : std::string();
    if (!is_blank(b)) {
      unique = true;
      replace_all(p, tok, b);
    } else {
      // O Sejda deixaria "[BOOKMARK_NAME]" literal no nome; usamos o nome do
      // arquivo original (o número da página entra adiante e evita colisões).
      replace_all(p, tok, orig);
    }
  }
  if (replace_number(p, "CURRENTPAGE", page)) unique = true;
  if (replace_number(p, "FILENUMBER", file_number)) unique = true;
  if (p.find("[TIMESTAMP]") != std::string::npos) {
    unique = true;
    replace_all(p, "[TIMESTAMP]", timestamp());
  }
  // ordem 100: prefixo intocado → prefixo + nome original
  if (p == pattern && !is_blank(orig)) p += orig;
  // ordem 200: sem variável que garanta nomes distintos → "página_"
  if (!unique) p = std::to_string(page) + "_" + p;
  p += ".pdf";
  return safe_filename(p);
}

std::string final_name(std::string name, int total) {
  replace_all(name, "[TOTAL_FILESNUMBER]", std::to_string(total));
  return shorten(name);
}

// ------------------------------------------------------------------ plano

struct Piece {
  int first = 0;  // base 1
  int last = 0;
  bool has_bookmark = false;
  std::string bookmark;
  std::string name;
  std::string tmp;
  int64_t bytes = 0;
  int bookmarks = 0;
  int fields = 0;
};

struct FlatItem {
  std::string title;
  int page;  // base 1
  int level;
};

void flatten(std::vector<QPDFOutlineObjectHelper> items, int level, const std::map<QPDFObjGen, int>& index,
             const std::vector<QH>& all, std::vector<FlatItem>& out, std::set<QPDFObjGen>& seen) {
  for (auto& it : items) {
    QH oh = it.getObjectHandle();
    if (oh.isIndirect()) {
      if (seen.count(oh.getObjGen())) continue;
      seen.insert(oh.getObjGen());
    }
    try {
      QH pg = dest_page(it.getDest(), &all);
      if (pg.isInitialized()) {
        auto f = index.find(pg.getObjGen());
        if (f != index.end()) out.push_back({it.getTitle(), f->second + 1, level});
      }
    } catch (std::exception&) {
    }
    if (level < 64) flatten(it.getKids(), level + 1, index, all, out, seen);
  }
}

std::vector<FlatItem> flat_outline(QPDF& q, const std::vector<QH>& all) {
  std::map<QPDFObjGen, int> index;
  for (size_t i = 0; i < all.size(); ++i) index[all[i].getObjGen()] = (int)i;
  QPDFOutlineDocumentHelper odh(q);
  std::vector<FlatItem> out;
  std::set<QPDFObjGen> seen;
  if (odh.hasOutlines()) flatten(odh.getTopLevelOutlines(), 1, index, all, out, seen);
  std::stable_sort(out.begin(), out.end(), [](const FlatItem& a, const FlatItem& b) { return a.page < b.page; });
  return out;
}

// Expressão regular no estilo Java (Pattern.DOTALL, matches = texto inteiro)
// para std::regex (ECMAScript).
std::regex java_regex(const std::string& src) {
  std::string s = src;
  auto flags = std::regex::ECMAScript;
  if (s.rfind("(?i)", 0) == 0) {
    flags |= std::regex::icase;
    s = s.substr(4);
  }
  if (s.rfind("(?s)", 0) == 0) s = s.substr(4);
  std::string r;
  bool in_class = false;
  for (size_t i = 0; i < s.size(); ++i) {
    char c = s[i];
    if (c == '\\' && i + 1 < s.size()) {
      r += c;
      r += s[++i];
      continue;
    }
    if (in_class) {
      if (c == ']') in_class = false;
      r += c;
      continue;
    }
    if (c == '[') in_class = true;
    if (c == '.')
      r += "[\\s\\S]";  // DOTALL
    else
      r += c;
  }
  return std::regex(r, flags);
}

// Páginas após as quais se corta (regras de SplitPages do Sejda).
std::vector<Piece> plan_by_closing(const std::set<int>& closing, int total,
                                   const std::map<int, std::string>* titles = nullptr) {
  std::set<int> opening{1};
  for (int c : closing) opening.insert(c + 1);
  std::vector<Piece> out;
  bool open = false;
  for (int p = 1; p <= total; ++p) {
    if (!open && opening.count(p)) {
      Piece pc;
      pc.first = p;
      if (titles) {
        auto t = titles->find(p);
        if (t != titles->end()) {
          pc.has_bookmark = true;
          pc.bookmark = t->second;
        }
      }
      out.push_back(pc);
      open = true;
    }
    if (open && (closing.count(p) || p == total)) {
      out.back().last = p;
      open = false;
    }
  }
  return out;
}

// ------------------------------------------------------------------ cópia

struct Writer {
  QPDF& src;
  std::vector<QH>& all;
  QPDFOutlineDocumentHelper& src_outlines;
  QPDFAcroFormDocumentHelper& src_form;
  const FlSplitOptions& o;
  int bookmarks = 0;
  int fields = 0;

  // Objeto do original (direto ou indireto) copiado para `dst`.
  QH foreign(QPDF& dst, QH v) {
    if (v.isIndirect()) return dst.copyForeignObject(v);
    if (v.isDictionary() || v.isArray()) return dst.copyForeignObject(src.makeIndirectObject(v.shallowCopy()));
    return v.shallowCopy();
  }

  void copy_doc_props(QPDF& dst) {
    QH info = src.getTrailer().getKey("/Info");
    if (info.isDictionary()) {
      QH copy = foreign(dst, info);
      if (!copy.isIndirect()) copy = dst.makeIndirectObject(copy);
      dst.getTrailer().replaceKey("/Info", copy);
    }
    QH sroot = src.getRoot();
    QH droot = dst.getRoot();
    for (const char* k : {"/ViewerPreferences", "/PageLayout", "/Lang"}) {
      QH v = sroot.getKey(k);
      if (!v.isNull()) droot.replaceKey(k, foreign(dst, v));
    }
    QH mode = sroot.getKey("/PageMode");
    if (mode.isName() && mode.getName() != "/UseOutlines") droot.replaceKey("/PageMode", QH::newName(mode.getName()));
  }

  // Monta a parte (páginas first..last, base 1) em `dst`.
  void build(QPDF& dst, int first, int last) {
    dst.emptyPDF();
    dst.setSuppressWarnings(true);
    QPDFPageDocumentHelper dst_pages(dst);
    QPDFAcroFormDocumentHelper dst_form(dst);
    bool has_form = o.keep_forms && src_form.hasAcroForm();
    std::map<QPDFObjGen, QH> page_map;
    for (int p = first; p <= last; ++p) {
      QH from = all[(size_t)p - 1];
      dst_pages.addPage(QPDFPageObjectHelper(from), false);
      QH copied = dst.getAllPages().back();
      page_map[from.getObjGen()] = copied;
      if (has_form) {
        std::set<QPDFObjGen> nf;
        dst_form.fixCopiedAnnotations(copied, from, src_form, &nf);
        fields += (int)nf.size();
      } else {
        QH annots = copied.getKey("/Annots");
        if (annots.isArray()) {
          QH keep = QH::newArray();
          for (auto& a : annots.aitems())
            if (!(a.isDictionary() && a.getKey("/Subtype").isNameAndEquals("/Widget"))) keep.appendItem(a);
          copied.replaceKey("/Annots", keep);
        }
      }
    }
    drop_dangling_links(dst);
    QH root = dst.getRoot();
    copy_doc_props(dst);
    if (!o.discard_bookmarks && src_outlines.hasOutlines()) {
      std::vector<Node> nodes;
      for (auto& it : src_outlines.getTopLevelOutlines()) convert_outline(it, page_map, nodes, 0, &all, false);
      if (!nodes.empty()) {
        QH ol = dst.makeIndirectObject(QH::newDictionary());
        ol.replaceKey("/Type", QH::newName("/Outlines"));
        int c = link_children(dst, ol, nodes);
        ol.replaceKey("/Count", QH::newInteger(c));
        root.replaceKey("/Outlines", ol);
        if (src.getRoot().getKey("/PageMode").isNameAndEquals("/UseOutlines"))
          root.replaceKey("/PageMode", QH::newName("/UseOutlines"));
        bookmarks += count_nodes(nodes);
      }
    }
    QH af = root.getKey("/AcroForm");
    if (af.isDictionary()) {
      QH f = af.getKey("/Fields");
      if (!f.isArray() || f.getArrayNItems() == 0) root.removeKey("/AcroForm");
    }
  }

  void write(QPDF& dst, const std::string& path) {
    QPDFWriter w(dst, path.c_str());
    setup(w);
    w.write();
  }

  std::shared_ptr<Buffer> write_memory(QPDF& dst) {
    QPDFWriter w(dst);
    w.setOutputMemory();
    setup(w);
    w.write();
    return w.getBufferSharedPointer();
  }

  void setup(QPDFWriter& w) {
    int ver = o.pdf_version;
    bool objstm_ok = true;
    if (ver > 0) {
      std::string v = std::to_string(ver / 10) + "." + std::to_string(ver % 10);
      w.forcePDFVersion(v);
      objstm_ok = ver >= 15;
    } else {
      w.setMinimumPDFVersion(src.getPDFVersion());
    }
    switch (o.compression) {
      case 1:  // neutro: fluxos como estão
        w.setObjectStreamMode(qpdf_o_disable);
        w.setCompressStreams(false);
        w.setDecodeLevel(qpdf_dl_none);
        break;
      case 2:  // descomprimir
        w.setObjectStreamMode(qpdf_o_disable);
        w.setCompressStreams(false);
        w.setDecodeLevel(qpdf_dl_generalized);
        break;
      default:
        w.setObjectStreamMode(objstm_ok ? qpdf_o_generate : qpdf_o_disable);
        w.setCompressStreams(true);
        w.setDecodeLevel(qpdf_dl_generalized);
        break;
    }
  }
};

// Estimativa do tamanho de cada objeto alcançável a partir das páginas (para
// dividir por tamanho sem gravar o arquivo a cada página).
struct SizeModel {
  std::map<QPDFObjGen, int64_t> size;            // objeto -> bytes
  std::vector<std::vector<QPDFObjGen>> page_objs;  // página -> objetos que ela usa

  static int64_t own_size(QH h) {
    if (h.isStream()) {
      QH d = h.getDict();
      int64_t len = d.getKey("/Length").isInteger() ? d.getKey("/Length").getIntValue() : 0;
      return (int64_t)d.unparse().size() + len + 40;
    }
    return (int64_t)h.unparseResolved().size() + 20;
  }

  void walk(QH h, std::set<QPDFObjGen>& seen, std::vector<QPDFObjGen>& list, const std::set<QPDFObjGen>& pages,
            QPDFObjGen self) {
    if (h.isIndirect()) {
      QPDFObjGen og = h.getObjGen();
      if (og != self && pages.count(og)) return;  // outra página (destino de link)
      if (!seen.insert(og).second) return;
      list.push_back(og);
      if (!size.count(og)) size[og] = own_size(h);
    }
    if (h.isArray()) {
      for (auto& it : h.aitems()) walk(it, seen, list, pages, self);
    } else if (h.isDictionary() || h.isStream()) {
      QH d = h.isStream() ? h.getDict() : h;
      for (auto& kv : d.ditems()) {
        if (kv.first == "/Parent" || kv.first == "/P") continue;
        walk(kv.second, seen, list, pages, self);
      }
    }
  }

  void build(const std::vector<QH>& all) {
    std::set<QPDFObjGen> pages;
    for (auto& p : all) pages.insert(p.getObjGen());
    page_objs.resize(all.size());
    for (size_t i = 0; i < all.size(); ++i) {
      std::set<QPDFObjGen> seen;
      walk(all[i], seen, page_objs[i], pages, all[i].getObjGen());
    }
  }

  int64_t base_overhead = 0;  // cabeçalho, catálogo, info, trailer

  // Tamanho previsto das páginas a..b (base 0, inclusivas).
  int64_t predict(int a, int b) const {
    std::set<QPDFObjGen> used;
    int64_t total = base_overhead;
    for (int i = a; i <= b; ++i)
      for (auto& og : page_objs[(size_t)i])
        if (used.insert(og).second) total += size.at(og) + 20;  // + entrada no xref
    return total + 10LL * (b - a + 1);
  }
};

struct Reporter {
  FlCompressProgress cb;
  void* user;
  void operator()(float f, int stage, int a, int b) const {
    if (cb) cb(user, f, stage, a, b);
  }
};

std::string join_path(const std::string& dir, const std::string& name) {
  if (dir.empty()) return name;
  char last = dir.back();
  if (last == '/' || last == '\\') return dir + name;
#ifdef _WIN32
  return dir + "\\" + name;
#else
  return dir + "/" + name;
#endif
}

bool path_exists(const std::string& p) {
#ifdef _WIN32
  return GetFileAttributesW(fl::widen(p).c_str()) != INVALID_FILE_ATTRIBUTES;
#else
  FILE* f = std::fopen(p.c_str(), "rb");
  if (f) std::fclose(f);
  return f != nullptr;
#endif
}

std::string lower(std::string s) {
  for (auto& c : s) c = (char)std::tolower((unsigned char)c);
  return s;
}

}  // namespace

extern "C" int32_t fl_split_name(const char* pattern, const char* original_name, int32_t page, int32_t file_number,
                                 const char* bookmark, int32_t total_files, char* out, int32_t cap) {
  std::string b = bookmark ? bookmark : "";
  std::string n = generate_name(pattern ? pattern : "", original_name ? original_name : "", page, file_number,
                                bookmark ? &b : nullptr);
  n = final_name(n, total_files);
  if (out && cap > 0) {
    size_t k = std::min(n.size(), (size_t)cap - 1);
    std::memcpy(out, n.data(), k);
    out[k] = 0;
  }
  return (int32_t)n.size();
}

extern "C" int32_t fl_pdf_bookmark_levels(const char* in, const char* password, int32_t* counts, int32_t max) {
  fl::clear_error();
  try {
    QPDF q;
    q.setSuppressWarnings(true);
    q.processFile(in, password && *password ? password : nullptr);
    fl::sanitize_page_tree(q);
    std::vector<QH> all = q.getAllPages();
    auto flat = flat_outline(q, all);
    int levels = 0;
    for (auto& f : flat) levels = std::max(levels, f.level);
    if (counts)
      for (int i = 0; i < max; ++i) counts[i] = 0;
    for (auto& f : flat)
      if (counts && f.level - 1 < max && !is_blank(f.title)) counts[f.level - 1]++;
    return levels;
  } catch (QPDFExc& x) {
    fl::set_error(x.getErrorCode() == qpdf_e_password ? "O PDF está protegido por senha"
                                                      : "Não foi possível ler o PDF (" + x.getMessageDetail() + ")");
  } catch (std::exception& x) {
    fl::set_error(std::string("Não foi possível ler o PDF (") + x.what() + ")");
  }
  return -1;
}

extern "C" int fl_pdf_split(const char* in, const char* password, const char* out_dir, const FlSplitOptions* opts,
                            FlSplitStats* stats, FlCompressProgress progress, FlSplitPart part, void* user) {
  fl::clear_error();
  if (!in || !opts || (!out_dir && !opts->dry_run)) {
    fl::set_error("Parâmetros inválidos");
    return 0;
  }
  const FlSplitOptions& o = *opts;
  Reporter report{progress, user};
  FlSplitStats st{};
  std::vector<Piece> pieces;
  std::string dir = out_dir ? out_dir : "";
  auto cleanup = [&]() {
    for (auto& p : pieces)
      if (!p.tmp.empty()) remove_path(p.tmp);
  };
  try {
    report(0.f, 0, 0, 0);
    QPDF src;
    src.setSuppressWarnings(true);
    src.processFile(in, password && *password ? password : nullptr);
    fl::sanitize_page_tree(src);
    src.pushInheritedAttributesToPage();
    std::vector<QH> all = src.getAllPages();
    int total = (int)all.size();
    st.pages = total;
    if (total == 0) {
      fl::set_error("O PDF não tem páginas");
      return 0;
    }
    QPDFOutlineDocumentHelper src_outlines(src);
    QPDFAcroFormDocumentHelper src_form(src);
    report(0.02f, 1, 0, 0);

    // ---- onde cortar
    std::set<int> closing;
    switch (o.mode) {
      case FL_SPLIT_EVERY_PAGE:
        for (int p = 1; p <= total; ++p) closing.insert(p);
        break;
      case FL_SPLIT_EVEN:
        for (int p = 2; p <= total; p += 2) closing.insert(p);
        break;
      case FL_SPLIT_ODD:
        for (int p = 1; p <= total; p += 2) closing.insert(p);
        break;
      case FL_SPLIT_AFTER:
        for (int i = 0; i < o.after_count; ++i)
          if (o.after && o.after[i] > 0 && o.after[i] <= total) closing.insert(o.after[i]);
        break;
      case FL_SPLIT_EVERY_N:
        if (o.every < 1) {
          fl::set_error("Informe um número de páginas maior que zero");
          return 0;
        }
        for (int p = o.every; p <= total; p += o.every) closing.insert(p);
        break;
      case FL_SPLIT_BOOKMARKS:
      case FL_SPLIT_SIZE:
        break;
      default:
        fl::set_error("Modo de divisão desconhecido");
        return 0;
    }

    if (o.mode == FL_SPLIT_BOOKMARKS) {
      std::regex re;
      try {
        re = java_regex(o.regex && *o.regex && !is_blank(o.regex) ? o.regex : ".+");
      } catch (std::regex_error&) {
        fl::set_error("Expressão regular inválida");
        return 0;
      }
      std::map<int, std::string> titles;  // página -> título (o último vence, como no Sejda)
      for (auto& f : flat_outline(src, all)) {
        if (f.level != o.level || is_blank(f.title)) continue;
        if (!std::regex_match(f.title, re)) continue;
        titles[f.page] = f.title;
      }
      if (titles.empty()) {
        fl::set_error("Nenhum marcador do nível escolhido" + std::string(o.regex && *o.regex ? " corresponde à expressão" : "") +
                      " — nada para dividir");
        return 0;
      }
      for (auto& t : titles) closing.insert(t.first - 1);
      pieces = plan_by_closing(closing, total, &titles);
    } else if (o.mode == FL_SPLIT_SIZE) {
      if (o.max_bytes < 1) {
        fl::set_error("Informe um tamanho maior que zero");
        return 0;
      }
    } else {
      if (closing.empty()) {
        fl::set_error("Nenhuma página válida para dividir (o PDF tem " + std::to_string(total) + " página" +
                      (total == 1 ? "" : "s") + ")");
        return 0;
      }
      pieces = plan_by_closing(closing, total);
    }

    std::string original = file_label(in);
    std::string pattern = o.name_pattern ? o.name_pattern : "";
    Writer wr{src, all, src_outlines, src_form, o};
    int64_t limit = o.max_bytes;

    if (o.mode == FL_SPLIT_SIZE) {
      SizeModel model;
      model.build(all);
      {
        // custo fixo de cada parte: cabeçalho, catálogo, árvore de páginas,
        // propriedades do documento e trailer
        QH info = src.getTrailer().getKey("/Info");
        model.base_overhead = 15 + 70 + 200 + (info.isDictionary() ? (int64_t)info.unparseResolved().size() : 0) + 40;
      }
      // Estimativa (objetos que cada página usa) guia a busca; cada candidata é
      // gravada em memória para conferir o tamanho real. Cada parte fica com o
      // máximo de páginas que cabe no limite (uma página maior que o limite vira
      // uma parte sozinha, como no PDFsam).
      struct Trial {
        int end = -1;
        std::shared_ptr<Buffer> buf;
        int bookmarks = 0, fields = 0;
      };
      double factor = 1.0;  // tamanho real / estimado (atualizado a cada gravação)
      int start = 0;        // base 0
      int k = 0;
      auto greedy = [&](int from, double f) {
        int e = from;
        while (e + 1 < total && model.predict(from, e + 1) * f <= (double)limit) ++e;
        return e;
      };
      while (start < total) {
        report(0.05f + 0.9f * start / total, 2, k + 1, 0);
        Trial best;          // maior candidata que coube
        int over = total;    // menor candidata que passou do limite
        Trial single_over;   // a 1ª página sozinha já passa do limite
        int cand = greedy(start, factor);
        for (int attempt = 0; attempt < 12; ++attempt) {
          if (cand >= over) cand = over - 1;
          if (cand <= best.end) break;
          QPDF dst;
          wr.bookmarks = wr.fields = 0;
          wr.build(dst, start + 1, cand + 1);
          auto buf = wr.write_memory(dst);
          int64_t bytes = (int64_t)buf->getSize();
          int64_t pred = std::max<int64_t>(model.predict(start, cand), 1);
          factor = (double)bytes / (double)pred;
          if (bytes <= limit) {
            best = {cand, buf, wr.bookmarks, wr.fields};
            if (cand + 1 >= total || cand + 1 >= over) break;
            int next = greedy(start, factor);
            cand = next > cand ? next : cand + 1;  // tenta ao menos mais uma página
          } else {
            over = cand;
            if (cand == start) {
              single_over = {cand, buf, wr.bookmarks, wr.fields};
              break;
            }
            int next = greedy(start, factor * 1.01);
            cand = std::min(next, cand - 1);
          }
        }
        Trial& t = best.end >= start ? best : single_over;
        if (t.end < start) {
          // não deveria ocorrer; garante progresso
          QPDF dst;
          wr.bookmarks = wr.fields = 0;
          wr.build(dst, start + 1, start + 1);
          t = {start, wr.write_memory(dst), wr.bookmarks, wr.fields};
        }
        Piece pc;
        pc.first = start + 1;
        pc.last = t.end + 1;
        pc.bytes = (int64_t)t.buf->getSize();
        pc.bookmarks = t.bookmarks;
        pc.fields = t.fields;
        if (!o.dry_run) {
          pc.tmp = join_path(dir, ".fipdf-dividir-" + std::to_string(k + 1) + ".tmp");
          if (!fl::write_file(pc.tmp, t.buf->getBuffer(), t.buf->getSize()))
            throw std::runtime_error("não foi possível gravar na pasta de destino");
        }
        pc.name = generate_name(pattern, original, pc.first, k + 1, nullptr);
        pieces.push_back(pc);
        start = t.end + 1;
        ++k;
      }
    } else {
      int n = (int)pieces.size();
      for (int k = 0; k < n; ++k) {
        Piece& pc = pieces[(size_t)k];
        pc.name = generate_name(pattern, original, pc.first, k + 1, pc.has_bookmark ? &pc.bookmark : nullptr);
        if (o.dry_run) continue;
        report(0.05f + 0.9f * k / n, 2, k + 1, n);
        QPDF dst;
        wr.bookmarks = wr.fields = 0;
        wr.build(dst, pc.first, pc.last);
        pc.bookmarks = wr.bookmarks;
        pc.fields = wr.fields;
        pc.tmp = join_path(dir, ".fipdf-dividir-" + std::to_string(k + 1) + ".tmp");
        wr.write(dst, pc.tmp);
        pc.bytes = (int64_t)fl::file_size(pc.tmp);
      }
    }
    for (auto& p : pieces) {
      st.bookmarks += p.bookmarks;
      st.fields += p.fields;
    }
  } catch (QPDFExc& x) {
    cleanup();
    if (x.getErrorCode() == qpdf_e_password)
      fl::set_error("O PDF está protegido por senha");
    else
      fl::set_error("Não foi possível ler o PDF (" + x.getMessageDetail() + ")");
    return 0;
  } catch (std::exception& x) {
    cleanup();
    fl::set_error(std::string("Falha ao dividir (") + x.what() + ")");
    return 0;
  }

  // ---- nomes finais: [TOTAL_FILESNUMBER], limite de tamanho e nomes repetidos
  int n = (int)pieces.size();
  std::set<std::string> used;
  for (auto& p : pieces) {
    std::string name = final_name(p.name, n);
    if (used.count(lower(name))) {
      // mesmo nome (ex.: dois marcadores com o mesmo título): "nome(1).pdf",
      // "nome(2).pdf"… como no PDFsam
      std::string base = strip_ext(name);
      for (int i = 1;; ++i) {
        std::string c = shorten(base + "(" + std::to_string(i) + ").pdf");
        if (!used.count(lower(c))) {
          name = c;
          break;
        }
      }
    }
    used.insert(lower(name));
    p.name = name;
  }

  if (!o.dry_run) {
    if (!o.overwrite) {
      for (auto& p : pieces)
        if (path_exists(join_path(dir, p.name))) {
          cleanup();
          fl::set_error("Já existe um arquivo chamado “" + p.name +
                        "” na pasta de destino. Ative “Substituir arquivos existentes” ou escolha outra pasta.");
          return 0;
        }
    }
    report(0.97f, 3, 0, 0);
    for (auto& p : pieces) {
      std::string dest = join_path(dir, p.name);
      remove_path(dest);
      if (!rename_path(p.tmp, dest)) {
        cleanup();
        fl::set_error("Não foi possível gravar “" + p.name + "”");
        return 0;
      }
      p.tmp.clear();
      st.out_bytes += p.bytes;
    }
  }
  st.files = n;
  for (auto& p : pieces)
    if (part) part(user, p.name.c_str(), p.first, p.last, p.bytes);
  report(1.f, 4, 0, 0);
  if (stats) *stats = st;
  return 1;
}
