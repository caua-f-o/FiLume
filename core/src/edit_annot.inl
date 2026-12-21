// Preencher e destacar: formulários (texto, caixas, opções, listas) e
// anotações padrão do PDF (marca-texto, sublinhado, tachado, texto, caneta,
// linhas, setas, formas e marcas ✓ ✗ ●). Incluído no fim de edit.cpp.
//
// As anotações saem como anotações de verdade (ISO 32000, 12.5), com
// aparência própria: outros programas mostram igual e podem movê-las ou
// apagá-las. Cada uma guarda em /FiLumeMark a descrição de que nasceu, para o
// FiPDF reabri-la editável; se outro programa a mudou, vira uma comum.

namespace {

const char* const kMarkKey = "/FiLumeMark";

struct AField {
  int page = 0;
  QH widget;       // a anotação
  QH field;        // o nó do campo com /T (guarda o /V)
  std::string name, type, on;
  int ff = 0;
};

struct AForeign {
  int page = 0;
  QH obj;
  bool hidden = false;
};

struct FieldSnap {
  std::vector<std::pair<QH, QH>> dicts;  // objeto, cópia rasa
  std::string value;
};

}  // namespace

struct FlAnnot {
  FlEdit* e = nullptr;
  std::vector<AField> fields;
  std::vector<AForeign> foreign;
  std::vector<QH> annots;                 // /Annots de cada página sem as marcas do FiPDF
  std::vector<std::pair<int, std::string>> own;  // marcas do FiPDF lidas do arquivo
  std::set<int> stripped;                 // páginas que tinham marcas nossas
  std::map<std::string, FieldSnap> orig;  // campos como vieram no arquivo
  std::set<std::string> filled;           // campos com valor diferente do original
  bool xfa = false, xfa_only = false, calc = false, form_rebuilt = false, need_ap = false;
  ~FlAnnot() { delete e; }
};

namespace {

QH inh_key(QH node, const char* k) {
  int guard = 0;
  for (QH f = node; f.isDictionary() && guard++ < 64; f = f.getKey("/Parent"))
    if (f.hasKey(k)) return f.getKey(k);
  return QH::newNull();
}

std::string str_of(QH o) {
  if (o.isString()) return o.getUTF8Value();
  if (o.isName()) return o.getName().substr(1);
  if (o.isStream()) {
    try {
      auto b = o.getStreamData();
      return QH::newString(std::string((const char*)b->getBuffer(), b->getSize())).getUTF8Value();
    } catch (std::exception&) {
    }
  }
  return "";
}

std::string name_of(QH o) { return o.isName() ? o.getName().substr(1) : ""; }

// Nome completo e nó com /T a que o widget pertence.
QH field_node(QH widget) {
  QH f = widget;
  int guard = 0;
  while (f.isDictionary() && !f.hasKey("/T") && f.getKey("/Parent").isDictionary() && guard++ < 64) f = f.getKey("/Parent");
  return f;
}

std::string full_name(QH node) {
  std::string n;
  int guard = 0;
  for (QH f = node; f.isDictionary() && guard++ < 64; f = f.getKey("/Parent"))
    if (f.getKey("/T").isString()) n = f.getKey("/T").getUTF8Value() + (n.empty() ? "" : "." + n);
  return n;
}

// Estado "marcado" de uma caixa ou opção.
std::string on_state(QH widget) {
  QH ap = widget.getKey("/AP");
  if (ap.isDictionary())
    for (const char* k : {"/N", "/D"}) {
      QH n = ap.getKey(k);
      if (n.isDictionary())
        for (auto& key : n.getKeys())
          if (key != "/Off") return key.substr(1);
    }
  return "";
}

std::vector<std::pair<std::string, std::string>> options_of(QH field) {
  std::vector<std::pair<std::string, std::string>> v;  // (gravado, mostrado)
  QH opt = inh_key(field, "/Opt");
  if (opt.isArray())
    for (auto& o : opt.aitems()) {
      if (o.isArray() && o.getArrayNItems() >= 2) v.push_back({str_of(o.getArrayItem(0)), str_of(o.getArrayItem(1))});
      else v.push_back({str_of(o), str_of(o)});
    }
  return v;
}

R rect_of(QH an) {
  R r;
  QH a = an.getKey("/Rect");
  if (a.isArray() && a.getArrayNItems() == 4) {
    r.add(numv(a.getArrayItem(0)), numv(a.getArrayItem(1)));
    r.add(numv(a.getArrayItem(2)), numv(a.getArrayItem(3)));
  }
  return r;
}

// Tela (u, v em 0..1, v para baixo) -> espaço da página.
void unmap(const Disp& d, double u, double v, double& x, double& y) {
  const R& c = d.crop;
  double w = c.x1 - c.x0, h = c.y1 - c.y0;
  switch (d.rot) {
    case 90: x = c.x0 + v * w, y = c.y0 + u * h; break;
    case 180: x = c.x1 - u * w, y = c.y0 + v * h; break;
    case 270: x = c.x1 - v * w, y = c.y1 - u * h; break;
    default: x = c.x0 + u * w, y = c.y1 - v * h;
  }
}

const char* rot_matrix(int rot) {
  switch (((rot % 360) + 360) % 360) {
    case 90: return "[0 1 -1 0 0 0]";
    case 180: return "[-1 0 0 -1 0 0]";
    case 270: return "[0 -1 1 0 0 0]";
    default: return "[1 0 0 1 0 0]";
  }
}

// ------------------------------------------------------------------ texto

struct TextFont {
  std::string family = "Liberation Sans";
  bool bold = false, italic = false, serif = false;
};

struct TextOut {
  Session& s;
  QH fonts = QH::newDictionary();
  std::map<NewFont*, std::string> names;
  std::set<char32_t> missing;

  NewFont* face_for(const TextFont& tf, char32_t c) {
    std::string err;
    const FaceInfo* fi = find_face(tf.family, tf.bold, tf.italic, tf.serif, nullptr);
    NewFont* first = fi ? new_font(s, fi, err) : nullptr;
    if (first && (c <= 0x20 || shaper_has(*first->sh, c))) return first;
    for (const FaceInfo* f : fallback_faces(tf.serif, tf.bold, tf.italic)) {
      NewFont* nf = new_font(s, f, err);
      if (nf && shaper_has(*nf->sh, c)) return nf;
    }
    if (c > 0x20) missing.insert(c);
    return first;
  }

  struct Piece {
    NewFont* nf;
    std::vector<ShapedGlyph> gl;
    std::u32string t;
  };
  double width = 0;  // da última linha medida, em 1/1000 em
  std::vector<Piece> split(const TextFont& tf, const std::u32string& line) {
    std::vector<Piece> v;
    for (char32_t c : line) {
      if (c == U'\t') c = U' ';
      if (c < 0x20) continue;
      NewFont* nf = (!v.empty() && (c == U' ' || shaper_has(*v.back().nf->sh, c)) && v.back().nf == face_for(tf, c)) ? v.back().nf
                                                                                                                   : face_for(tf, c);
      if (!nf) continue;
      if (!shaper_has(*nf->sh, c)) c = U'?';
      if (v.empty() || v.back().nf != nf) v.push_back({nf, {}, {}});
      v.back().t += c;
    }
    width = 0;
    for (auto& p : v) {
      char32_t miss = 0;
      shape(*p.nf->sh, p.t, p.gl, &miss);
      for (auto& g : p.gl) width += g.adv;
    }
    return v;
  }
  double measure(const TextFont& tf, const std::u32string& line) {
    split(tf, line);
    return width;
  }
  // Operadores que desenham a linha a partir da posição de texto atual.
  std::string show(const TextFont& tf, const std::u32string& line, double size) {
    std::string o;
    for (auto& p : split(tf, line)) {
      auto it = names.find(p.nf);
      if (it == names.end()) it = names.emplace(p.nf, "/FlA" + std::to_string(names.size() + 1)).first;
      std::string tj = "[";
      for (size_t k = 0; k < p.gl.size(); ++k) {
        auto& g = p.gl[k];
        std::u32string u;
        size_t to = k + 1 < p.gl.size() ? p.gl[k + 1].cluster : p.t.size();
        for (size_t c = g.cluster; c < to && c < p.t.size(); ++c) u += p.t[c];
        if (p.nf->gids.insert(g.gid).second) p.nf->dirty = true;
        if (!u.empty()) p.nf->uni.emplace(g.gid, u);
        std::string b{(char)(g.gid >> 8), (char)(g.gid & 255)};
        tj += hex_bytes(b);
        double adj = shaper_width(*p.nf->sh, g.gid) - g.adv;
        if (std::fabs(adj) > 0.01) tj += " " + num(adj) + " ";
      }
      o += it->second + " " + num(size) + " Tf\n" + tj + "] TJ\n";
    }
    return o;
  }
  QH resources() {
    QH res = QH::newDictionary();
    for (auto& [nf, n] : names) {
      refresh_font(s, *nf);
      fonts.replaceKey(n, nf->type0);
    }
    if (!names.empty()) res.replaceKey("/Font", fonts);
    return res;
  }
};

QH form_xobject(QPDF& q, const std::string& body, double w, double h, QH res, const char* matrix) {
  QH st = q.newStream();
  st.replaceStreamData(body, QH::newNull(), QH::newNull());
  QH sd = st.getDict();
  sd.replaceKey("/Type", QH::newName("/XObject"));
  sd.replaceKey("/Subtype", QH::newName("/Form"));
  sd.replaceKey("/BBox", QH::parse("[0 0 " + num(w) + " " + num(h) + "]"));
  sd.replaceKey("/Matrix", QH::parse(matrix));
  sd.replaceKey("/Resources", res);
  return st;
}

std::string color_op(QH arr, bool stroke) {
  if (!arr.isArray() || arr.getArrayNItems() == 0) return "";
  std::string o;
  for (auto& it : arr.aitems()) o += num(numv(it)) + " ";
  int n = arr.getArrayNItems();
  return o + (n == 1 ? (stroke ? "G" : "g") : n == 3 ? (stroke ? "RG" : "rg") : (stroke ? "K" : "k"));
}

// ------------------------------------------------------------------ aparência dos campos

struct FieldLook {
  double w = 0, h = 0, bw = 0;
  int rot = 0;
  std::string deco;  // fundo e borda
};

FieldLook field_look(QH widget) {
  FieldLook L;
  R r = rect_of(widget);
  if (r.empty()) return L;
  L.w = r.x1 - r.x0, L.h = r.y1 - r.y0;
  QH mk = widget.getKey("/MK");
  if (mk.isDictionary()) L.rot = (((int)numv(mk.getKey("/R"), 0) % 360) + 360) % 360;
  if (L.rot % 180 == 90) std::swap(L.w, L.h);
  double bw = 1;
  QH bs = widget.getKey("/BS"), bo = widget.getKey("/Border");
  if (bs.isDictionary() && bs.getKey("/W").isNumber()) bw = numv(bs.getKey("/W"));
  else if (bo.isArray() && bo.getArrayNItems() >= 3) bw = numv(bo.getArrayItem(2), 1);
  if (mk.isDictionary()) {
    std::string bg = color_op(mk.getKey("/BG"), false), bc = color_op(mk.getKey("/BC"), true);
    if (!bg.empty()) L.deco += bg + "\n0 0 " + num(L.w) + " " + num(L.h) + " re f\n";
    if (!bc.empty() && bw > 0) {
      L.bw = bw;
      std::string style = bs.isDictionary() ? name_of(bs.getKey("/S")) : "";
      if (style == "U") L.deco += bc + "\n" + num(bw) + " w\n0 " + num(bw / 2) + " m " + num(L.w) + " " + num(bw / 2) + " l S\n";
      else
        L.deco += bc + "\n" + num(bw) + " w\n" + (style == "D" ? "[3] 0 d\n" : "") + num(bw / 2) + " " + num(bw / 2) + " " + num(L.w - bw) + " " +
                  num(L.h - bw) + " re S\n";
    }
  }
  if (!L.deco.empty()) L.deco = "q\n" + L.deco + "Q\n";
  return L;
}

// Gera a aparência de um campo de texto, lista ou caixa de combinação.
void text_field_ap(FlAnnot* a, const AField& f, const std::string& shown) {
  Session& s = a->e->s;
  FieldLook L = field_look(f.widget);
  if (L.w <= 0 || L.h <= 0) return;
  QH af = s.q.getRoot().getKey("/AcroForm");
  QH dao = inh_key(f.widget, "/DA");
  if (!dao.isString() && af.isDictionary()) dao = af.getKey("/DA");
  std::string da = dao.isString() ? dao.getUTF8Value() : "";
  double size = 0;
  std::string color = "0 g", font;
  {
    std::vector<std::string> t;
    std::istringstream is(da);
    for (std::string x; is >> x;) t.push_back(x);
    for (size_t i = 0; i < t.size(); ++i) {
      if (t[i] == "Tf" && i >= 1) {
        size = std::fabs(std::atof(t[i - 1].c_str()));
        if (i >= 2) font = t[i - 2];
      }
      size_t n = t[i] == "g" ? 1 : t[i] == "rg" ? 3 : t[i] == "k" ? 4 : 0;
      if (n && i >= n) {
        color.clear();
        for (size_t k = i - n; k <= i; ++k) color += t[k] + (k < i ? " " : "");
      }
    }
  }
  TextFont tf;
  if (font.size() > 1) {
    std::string base = font.substr(1);
    QH dr = af.isDictionary() ? af.getKey("/DR") : QH::newNull();
    QH fd = dr.isDictionary() ? dr.getKey("/Font") : QH::newNull();
    if (fd.isDictionary() && fd.getKey(font).isDictionary() && fd.getKey(font).getKey("/BaseFont").isName())
      base = fd.getKey(font).getKey("/BaseFont").getName().substr(1);
    std::string fam, lb = fl::lower(base);
    family_of(base, fam, tf.bold, tf.italic);
    if (lb == "helv" || lb.find("helvetica") != std::string::npos || lb == "hebo") {
      tf.bold = tf.bold || lb == "hebo";
    } else if (lb == "tiro" || lb == "tibo" || lb.rfind("times", 0) == 0) {
      tf.family = "Liberation Serif", tf.serif = true, tf.bold = tf.bold || lb == "tibo";
    } else if (lb == "cour" || lb == "cobo" || lb.rfind("courier", 0) == 0) {
      tf.family = "Liberation Mono", tf.bold = tf.bold || lb == "cobo";
    } else if (!fam.empty()) {
      tf.family = fam;
    }
  }
  bool choice = f.type == "choice", combo = choice && (f.ff & (1 << 17));
  bool multi = !choice && (f.ff & (1 << 12)), pass = !choice && (f.ff & (1 << 13)), comb = !choice && !multi && !pass && (f.ff & (1 << 24));
  int maxlen = (int)numv(inh_key(f.widget, "/MaxLen"), 0);
  QH qo = inh_key(f.widget, "/Q");
  int qa = qo.isInteger() ? (int)qo.getIntValue() : af.isDictionary() ? (int)numv(af.getKey("/Q"), 0) : 0;
  std::u32string u;
  for (char32_t c : utf32(shown))
    if (c != U'\r') u += pass ? U'*' : c;
  TextOut out{s};
  const double asc = 0.905, desc = 0.212, lead = 1.15, pad = std::max(2.0, 2 * L.bw);
  double iw = std::max(1.0, L.w - 2 * pad), ih = std::max(1.0, L.h - 2 * std::max(1.0, L.bw));
  std::string body;
  auto line_at = [&](const std::u32string& t, double x, double y) { return "1 0 0 1 " + num(x) + " " + num(y) + " Tm\n" + out.show(tf, t, size); };
  auto wrap_lines = [&](double sz) {
    std::vector<std::u32string> lines;
    std::u32string cur;
    auto fits = [&](const std::u32string& t) { return out.measure(tf, t) * sz / 1000 <= iw; };
    size_t i = 0;
    while (i <= u.size()) {
      if (i == u.size() || u[i] == U'\n') {
        lines.push_back(cur), cur.clear(), ++i;
        continue;
      }
      size_t j = i;
      while (j < u.size() && u[j] == U' ') ++j;
      while (j < u.size() && u[j] != U' ' && u[j] != U'\n') ++j;
      std::u32string word = u.substr(i, j - i);
      if (!cur.empty() && !fits(cur + word)) {
        lines.push_back(cur), cur.clear();
        size_t sp = word.find_first_not_of(U' ');
        word = sp == std::u32string::npos ? U"" : word.substr(sp);
      }
      // palavra maior que a linha: quebra onde couber
      while (word.size() > 1 && !fits(cur + word)) {
        size_t n = 1;
        while (n < word.size() && fits(cur + word.substr(0, n + 1))) ++n;
        lines.push_back(cur + word.substr(0, n)), cur.clear();
        word = word.substr(n);
      }
      cur += word;
      i = j;
    }
    return lines;
  };
  if (choice && !combo) {  // lista aberta: todas as opções, a escolhida realçada
    auto opts = options_of(f.field);
    if (size <= 0) size = 12;
    double y = L.h - L.bw - 1;
    int top = std::max(0, (int)numv(inh_key(f.widget, "/TI"), 0));
    int vis = std::max(1, (int)(ih / (size * lead))), at = 0;
    for (size_t k = 0; k < opts.size(); ++k)
      if (opts[k].second == shown) at = (int)k;
    if (at < top || at >= top + vis) top = std::max(0, at - vis + 1);
    std::string sel, txt;
    for (size_t k = (size_t)top; k < opts.size() && y > 0; ++k, y -= size * lead) {
      if (opts[k].second == shown && !shown.empty())
        sel += "0.6 0.75686 0.8549 rg\n" + num(L.bw) + " " + num(y - size * lead) + " " + num(L.w - 2 * L.bw) + " " + num(size * lead) + " re f\n";
      txt += line_at(utf32(opts[k].second), pad, y - asc * size);
    }
    body = sel + "BT\n" + color + "\n" + txt + "ET\n";
  } else if (comb && maxlen > 0) {
    double cell = L.w / maxlen;
    if (size <= 0) {
      size = ih / (asc + desc);
      for (char32_t c : u) {
        double cw = out.measure(tf, std::u32string(1, c)) / 1000;
        if (cw > 0) size = std::min(size, cell * 0.95 / cw);
      }
    }
    double y = (L.h - (asc + desc) * size) / 2 + desc * size;
    int n = (int)std::min<size_t>(u.size(), (size_t)maxlen);
    int first = qa == 2 ? maxlen - n : qa == 1 ? (maxlen - n) / 2 : 0;
    body = "BT\n" + color + "\n";
    for (int k = 0; k < n; ++k) {
      std::u32string c(1, u[(size_t)k]);
      double cw = out.measure(tf, c) * size / 1000;
      body += line_at(c, (first + k + 0.5) * cell - cw / 2, y);
    }
    body += "ET\n";
  } else if (multi) {
    std::vector<std::u32string> lines;
    if (size <= 0) {
      size = 12;
      lines = wrap_lines(size);
      while (size > 4 && lines.size() * lead * size > ih) size -= 0.5, lines = wrap_lines(size);
    } else {
      lines = wrap_lines(size);
    }
    double y = L.h - pad - asc * size;
    body = "BT\n" + color + "\n";
    for (auto& l : lines) {
      double lw = out.measure(tf, l) * size / 1000;
      body += line_at(l, qa == 1 ? (L.w - lw) / 2 : qa == 2 ? L.w - pad - lw : pad, y);
      y -= lead * size;
    }
    body += "ET\n";
  } else {
    for (auto& c : u)
      if (c == U'\n') c = U' ';
    double uw = out.measure(tf, u) / 1000;
    if (size <= 0) {
      size = ih / (asc + desc);
      if (uw > 0) size = std::min(size, iw / uw);
      size = std::max(size, 4.0);
    }
    double lw = uw * size;
    body = "BT\n" + color + "\n" +
           line_at(u, qa == 1 ? (L.w - lw) / 2 : qa == 2 ? L.w - pad - lw : pad, (L.h - (asc + desc) * size) / 2 + desc * size) + "ET\n";
  }
  double m = std::max(1.0, L.bw);
  std::string cs = L.deco + "/Tx BMC\nq\n" + num(m) + " " + num(m) + " " + num(std::max(0.0, L.w - 2 * m)) + " " +
                   num(std::max(0.0, L.h - 2 * m)) + " re W n\n" + body + "Q\nEMC\n";
  QH st = form_xobject(s.q, cs, L.w, L.h, out.resources(), rot_matrix(L.rot));
  QH ap = QH::newDictionary();
  ap.replaceKey("/N", st);
  QH(f.widget).replaceKey("/AP", ap);
}

// Caixa ou opção sem aparência no arquivo: desenha uma (✓ ou ●).
void ensure_button_ap(FlAnnot* a, AField& f) {
  if (!f.on.empty()) return;
  FieldLook L = field_look(f.widget);
  if (L.w <= 0 || L.h <= 0) return;
  double w = L.w, h = L.h, k = std::min(w, h), x = (w - k) / 2, y = (h - k) / 2;
  std::string mark;
  if (f.type == "radio") {
    double r = k * 0.26, c = r * 0.5523, cx = w / 2, cy = h / 2;
    mark = "q 0 g " + num(cx + r) + " " + num(cy) + " m " + num(cx + r) + " " + num(cy + c) + " " + num(cx + c) + " " + num(cy + r) + " " + num(cx) + " " +
           num(cy + r) + " c " + num(cx - c) + " " + num(cy + r) + " " + num(cx - r) + " " + num(cy + c) + " " + num(cx - r) + " " + num(cy) + " c " +
           num(cx - r) + " " + num(cy - c) + " " + num(cx - c) + " " + num(cy - r) + " " + num(cx) + " " + num(cy - r) + " c " + num(cx + c) + " " +
           num(cy - r) + " " + num(cx + r) + " " + num(cy - c) + " " + num(cx + r) + " " + num(cy) + " c f Q\n";
  } else {
    mark = "q 0 G 1 J 1 j " + num(k * 0.12) + " w " + num(x + k * 0.22) + " " + num(y + k * 0.5) + " m " + num(x + k * 0.42) + " " + num(y + k * 0.27) +
           " l " + num(x + k * 0.8) + " " + num(y + k * 0.76) + " l S Q\n";
  }
  QPDF& q = a->e->s.q;
  QH n = QH::newDictionary();
  QH as = f.widget.getKey("/AS");
  f.on = as.isName() && as.getName() != "/Off" ? as.getName().substr(1) : "Yes";
  n.replaceKey("/" + f.on, form_xobject(q, L.deco + mark, w, h, QH::newDictionary(), rot_matrix(L.rot)));
  n.replaceKey("/Off", form_xobject(q, L.deco, w, h, QH::newDictionary(), rot_matrix(L.rot)));
  QH ap = QH::newDictionary();
  ap.replaceKey("/N", n);
  f.widget.replaceKey("/AP", ap);
}

std::string field_value(AField f) {
  if (f.type == "check" || f.type == "radio") {
    QH as = f.widget.getKey("/AS");
    std::string v = as.isName() ? as.getName().substr(1) : str_of(inh_key(f.widget, "/V"));
    return v == "Off" ? "" : v;
  }
  QH v = inh_key(f.widget, "/V");
  if (v.isArray()) v = v.getArrayNItems() > 0 ? v.getArrayItem(0) : QH::newNull();
  return str_of(v);
}

std::string shown_value(const AField& f, const std::string& v) {
  if (f.type == "choice")
    for (auto& [exp, disp] : options_of(f.field))
      if (exp == v) return disp;
  return v;
}

// ------------------------------------------------------------------ formulário perdido

// A cópia de páginas da PDFium leva as caixas dos campos, mas perde o /Parent
// (nome, valor e agrupamento dos campos com filhos: botões de opção, nomes com
// ponto) e o /AcroForm. Antes de copiar, cada caixa recebe tudo o que herda em
// /FiLumeField; depois, `regroup_fields` refaz a árvore.
const char* const kFieldKey = "/FiLumeField";

int tag_fields(QPDF& q, const std::vector<QH>& pages) {
  static std::atomic<int> serial{0};
  int doc = ++serial, n = 0;
  QH af = q.getRoot().getKey("/AcroForm");
  if (!af.isDictionary()) return 0;
  QH dr = af.getKey("/DR");
  QH fonts = dr.isDictionary() ? dr.getKey("/Font") : QH::newNull();
  QH need = af.getKey("/NeedAppearances");
  std::map<std::string, int> ordinal;
  std::vector<QH> done;
  for (auto& pg : pages) {
    QH arr = QH(pg).getKey("/Annots");
    if (!arr.isArray()) continue;
    for (auto& an : arr.aitems()) {
      if (!an.isDictionary() || name_of(an.getKey("/Subtype")) != "Widget" || an.hasKey(kFieldKey)) continue;
      QH ft = inh_key(an, "/FT");
      std::string name = full_name(an);
      if (ft.isNull() || name.empty()) continue;
      QH d = QH::newDictionary();
      for (const char* k : {"/FT", "/Ff", "/V", "/DV", "/DA", "/Q", "/MaxLen", "/Opt", "/TU", "/TM"}) {
        QH v = inh_key(an, k);
        if (!v.isNull()) d.replaceKey(k, v);
      }
      if (!d.hasKey("/DA") && af.getKey("/DA").isString()) d.replaceKey("/DA", af.getKey("/DA"));
      if (name_of(ft) == "Sig") d.removeKey("/V");  // a assinatura não vale num arquivo remontado
      d.replaceKey("/T", QH::newUnicodeString(name));
      d.replaceKey("/D", QH::newInteger(doc));
      d.replaceKey("/K", QH::newInteger(ordinal[name]++));
      if (need.isBool() && need.getBoolValue()) d.replaceKey("/NA", QH::newBool(true));
      // a fonte citada no /DA mora no /DR do formulário
      std::string da = str_of(d.getKey("/DA"));
      size_t a = da.find('/');
      if (a != std::string::npos && fonts.isDictionary()) {
        std::string fn = da.substr(a, da.find_first_of(" \t\r\n", a) - a);
        if (fn.size() > 1 && fonts.hasKey(fn)) {
          QH f = QH::newDictionary();
          f.replaceKey(fn, fonts.getKey(fn));
          d.replaceKey("/F", f);
        }
      }
      an.replaceKey(kFieldKey, d);
      done.push_back(an);
      ++n;
    }
  }
  for (auto& an : done) {
    an.removeKey("/Parent");
    if (name_of(an.getKey(kFieldKey).getKey("/FT")) == "Sig") an.removeKey("/V");
  }
  return n;
}

// Caixas marcadas por `tag_fields` viram campos de novo. Nomes repetidos (dois
// formulários iguais juntados, página duplicada) ganham "_2", "_3"…: com o
// mesmo nome seriam um campo só e um valor apagaria o outro.
void regroup_fields(QPDF& q, const std::vector<QH>& pages, QH af) {
  struct Group {
    std::string name;
    int doc = 0;
    std::vector<QH> w;
    std::set<long long> ord;
  };
  std::vector<Group> groups;
  for (auto& pg : pages) {
    QH arr = QH(pg).getKey("/Annots");
    if (!arr.isArray()) continue;
    int i = -1;
    for (auto& an : arr.aitems()) {
      ++i;
      if (!an.isDictionary() || !an.getKey(kFieldKey).isDictionary()) continue;
      if (!an.isIndirect()) {
        an = q.makeIndirectObject(an);
        arr.setArrayItem(i, an);
      }
      QH d = an.getKey(kFieldKey);
      std::string name = str_of(d.getKey("/T"));
      int doc = d.getKey("/D").isInteger() ? (int)d.getKey("/D").getIntValue() : 0;
      long long k = d.getKey("/K").isInteger() ? d.getKey("/K").getIntValue() : 0;
      Group* g = nullptr;
      for (auto& o : groups)
        if (o.doc == doc && o.name == name && !o.ord.count(k)) {
          g = &o;
          break;
        }
      if (!g) {
        groups.push_back({name, doc, {}, {}});
        g = &groups.back();
      }
      g->ord.insert(k);
      g->w.push_back(an);
    }
  }
  if (groups.empty()) return;
  QH fields = af.getKey("/Fields");
  std::map<std::string, QH> tree;  // nós intermediários por nome completo
  std::set<std::string> used;
  for (auto& f : fields.aitems()) used.insert(full_name(f));
  std::set<std::string> prefixes;
  for (auto& g : groups)
    for (size_t p = g.name.find('.'); p != std::string::npos; p = g.name.find('.', p + 1)) prefixes.insert(g.name.substr(0, p));
  QH fonts = QH::newNull();
  for (auto& g : groups) {
    std::string name = g.name;
    for (int k = 2; used.count(name) || prefixes.count(name); ++k) name = g.name + "_" + std::to_string(k);
    used.insert(name);
    // pais: "pessoa.nome" -> pessoa / nome
    QH parent = QH::newNull();
    size_t from = 0;
    for (size_t p = name.find('.'); p != std::string::npos; p = name.find('.', p + 1)) {
      std::string pre = name.substr(0, p);
      auto it = tree.find(pre);
      if (it == tree.end()) {
        QH n = q.makeIndirectObject(QH::newDictionary());
        n.replaceKey("/T", QH::newUnicodeString(name.substr(from, p - from)));
        n.replaceKey("/Kids", QH::newArray());
        if (parent.isNull()) {
          fields.appendItem(n);
        } else {
          n.replaceKey("/Parent", parent);
          parent.getKey("/Kids").appendItem(n);
        }
        it = tree.emplace(pre, n).first;
      }
      parent = it->second;
      from = p + 1;
    }
    QH d = g.w[0].getKey(kFieldKey);
    bool one = g.w.size() == 1;
    QH field = one ? g.w[0] : q.makeIndirectObject(QH::newDictionary());
    for (const char* k : {"/FT", "/Ff", "/V", "/DV", "/DA", "/Q", "/MaxLen", "/Opt", "/TU", "/TM"}) {
      if (d.hasKey(k) && !(one && field.hasKey(k))) field.replaceKey(k, d.getKey(k));
      if (!one)
        for (auto& w : g.w)
          if (std::string(k) != "/DA" && std::string(k) != "/Q") w.removeKey(k);
    }
    field.replaceKey("/T", QH::newUnicodeString(name.substr(from)));
    if (parent.isNull()) {
      fields.appendItem(field);
    } else {
      field.replaceKey("/Parent", parent);
      parent.getKey("/Kids").appendItem(field);
    }
    if (!one) {
      QH kids = QH::newArray();
      for (auto& w : g.w) {
        w.removeKey("/T");
        w.replaceKey("/Parent", field);
        kids.appendItem(w);
      }
      field.replaceKey("/Kids", kids);
    }
    if (d.getKey("/NA").isBool()) af.replaceKey("/NeedAppearances", QH::newBool(true));
    if (d.getKey("/F").isDictionary()) {
      if (!af.getKey("/DR").isDictionary()) af.replaceKey("/DR", QH::newDictionary());
      if (!af.getKey("/DR").getKey("/Font").isDictionary()) af.getKey("/DR").replaceKey("/Font", QH::newDictionary());
      fonts = af.getKey("/DR").getKey("/Font");
      for (auto& [k, v] : d.getKey("/F").ditems())
        if (!fonts.hasKey(k) || (k == "/Helv" && !fonts.getKey(k).isIndirect())) fonts.replaceKey(k, v);
    }
    for (auto& w : g.w) w.removeKey(kFieldKey);
  }
}

// Páginas copiadas de outro PDF trazem os campos mas não o /AcroForm; sem ele
// nenhum programa deixa preencher. Refaz a lista a partir das páginas.
bool rebuild_acroform(QPDF& q, const std::vector<QH>& pages) {
  QH root = q.getRoot();
  QH af = root.getKey("/AcroForm");
  if (af.isDictionary() && af.getKey("/Fields").isArray() && af.getKey("/Fields").getArrayNItems() > 0) return false;
  QH fields = QH::newArray();
  std::set<QPDFObjGen> seen;
  bool tagged = false;
  for (auto& pg : pages) {
    QH arr = QH(pg).getKey("/Annots");
    if (!arr.isArray()) continue;
    int i = -1;
    for (auto& an : arr.aitems()) {
      ++i;
      if (!an.isDictionary() || name_of(an.getKey("/Subtype")) != "Widget" || (inh_key(an, "/FT").isNull() && !an.hasKey(kFieldKey))) continue;
      if (an.getKey(kFieldKey).isDictionary()) {
        tagged = true;
        continue;
      }
      if (!an.isIndirect()) {
        an = q.makeIndirectObject(an);
        arr.setArrayItem(i, an);
      }
      QH top = an;
      int guard = 0;
      while (top.getKey("/Parent").isDictionary() && guard++ < 64) top = top.getKey("/Parent");
      if (top.isIndirect() && seen.insert(top.getObjGen()).second) fields.appendItem(top);
    }
  }
  if (seen.empty() && !tagged) return false;
  if (!af.isDictionary()) {
    af = QH::parse(
        "<< /DA (/Helv 0 Tf 0 g) /DR << /Font << "
        "/Helv << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> "
        "/ZaDb << /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats >> >> >> >>");
    root.replaceKey("/AcroForm", q.makeIndirectObject(af));
    af = root.getKey("/AcroForm");
  }
  af.replaceKey("/Fields", fields);
  if (tagged) regroup_fields(q, pages, af);
  return true;
}

// ------------------------------------------------------------------ marcas

// "tipo cor espessura alfa preench fonte texto pontos": campos separados por
// tab. Pontos: "u v u v…" (frações da página exibida).
struct AMark {
  char kind = 0;  // H U S (texto) · I (caneta) · L A (linha, seta) · R E (formas) · T (texto) · C X D (✓ ✗ ●)
  uint32_t color = 0;
  double width = 1, alpha = 1;
  bool filled = false;
  uint32_t fill = 0;
  std::string font;  // T: "sans|serif|mono" + "b" + "i"; I: "m" (multiplica, marca-texto livre)
  std::string text;  // linhas separadas por \n; \v = quebra automática
  std::vector<double> p;
};

bool parse_mark(const std::string& line, AMark& m) {
  auto f = split_tabs(line);
  if (f.size() < 8 || f[0].size() != 1 || !strchr("HUSILARETCXD", f[0][0])) return false;
  m.kind = f[0][0];
  m.color = (uint32_t)std::strtoul(f[1].c_str(), nullptr, 16) & 0xFFFFFF;
  m.width = std::clamp(QUtil::is_number(f[2].c_str()) ? std::stod(f[2]) : 1.0, 0.1, 400.0);
  m.alpha = std::clamp(QUtil::is_number(f[3].c_str()) ? std::stod(f[3]) : 1.0, 0.02, 1.0);
  m.filled = f[4] != "-";
  if (m.filled) m.fill = (uint32_t)std::strtoul(f[4].c_str(), nullptr, 16) & 0xFFFFFF;
  m.font = f[5];
  m.text = unesc(f[6]);
  const char* c = f[7].c_str();
  for (;;) {
    while (*c == ' ') ++c;
    const char* e = c;
    while (*e && *e != ' ') ++e;
    if (e == c) break;
    std::string t(c, e);
    if (!QUtil::is_number(t.c_str())) return false;
    m.p.push_back(std::stod(t));
    c = e;
  }
  size_t n = m.p.size();
  if (n % 2) return false;
  if (m.kind == 'H' || m.kind == 'U' || m.kind == 'S') return n >= 4 && n % 4 == 0;
  if (m.kind == 'I') return n >= 2;
  if (m.kind == 'T') return n >= 2;
  return n >= 4;
}

std::string rgb_nums(uint32_t c) {
  return num(((c >> 16) & 255) / 255.0) + " " + num(((c >> 8) & 255) / 255.0) + " " + num((c & 255) / 255.0);
}

std::string ellipse_path(double cx, double cy, double rx, double ry) {
  const double k = 0.5522847;
  auto P = [&](double x, double y) { return num(cx + x * rx) + " " + num(cy + y * ry) + " "; };
  return P(1, 0) + "m " + P(1, k) + P(k, 1) + P(0, 1) + "c " + P(-k, 1) + P(-1, k) + P(-1, 0) + "c " + P(-1, -k) + P(-k, -1) + P(0, -1) + "c " +
         P(k, -1) + P(1, -k) + P(1, 0) + "c h ";
}

// Assinatura da posição: se outro programa mover a anotação ou girar a página,
// a descrição guardada não vale mais.
std::string place_sig(const Disp& d, const R& r) {
  char b[200];
  std::snprintf(b, sizeof b, "%d,%.1f,%.1f,%.1f,%.1f,%.1f,%.1f,%.1f,%.1f", d.rot, d.crop.x0, d.crop.y0, d.crop.x1, d.crop.y1, r.x0, r.y0, r.x1, r.y1);
  for (char* c = b; *c; ++c)
    if (*c == ';') *c = '.';
  return b;
}

QH build_mark(Session& s, int page, const AMark& m, const std::string& line, std::set<char32_t>& missing) {
  QH pg = s.pages[(size_t)page];
  Disp d = disp_of(pg);
  const double W = d.W(), H = d.H();
  // pontos em coordenadas da tela, em pontos, y para baixo
  std::vector<std::pair<double, double>> P;
  for (size_t i = 0; i + 1 < m.p.size(); i += 2) P.push_back({m.p[i] * W, m.p[i + 1] * H});
  R b;
  for (auto& [x, y] : P) b.add(x, y);
  TextOut out{s};
  TextFont tf;
  std::vector<std::u32string> rows;
  const double size = m.width, lead = 1.149, asc = 0.905;
  double pad = 0;
  switch (m.kind) {
    case 'H': break;
    case 'U':
    case 'S': pad = 1; break;
    case 'I': pad = m.width / 2 + 0.5; break;
    case 'L': pad = m.width / 2 + 0.5; break;
    case 'A': pad = m.width * 2.2 + 3; break;
    case 'T': {
      if (m.font.rfind("serif", 0) == 0) tf.family = "Liberation Serif", tf.serif = true;
      if (m.font.rfind("mono", 0) == 0) tf.family = "Liberation Mono";
      size_t c = m.font.find(':');
      if (c != std::string::npos) {
        tf.bold = m.font.find('b', c) != std::string::npos;
        tf.italic = m.font.find('i', c) != std::string::npos;
      }
      std::u32string cur;
      for (char32_t ch : utf32(m.text)) {
        if (ch == U'\n' || ch == U'\v') rows.push_back(cur), cur.clear();
        else cur += ch;
      }
      rows.push_back(cur);
      double w = 1;
      for (auto& r : rows) w = std::max(w, out.measure(tf, r) * size / 1000);
      R nb;
      nb.add(P[0].first, P[0].second);
      nb.add(P[0].first + w, P[0].second + rows.size() * lead * size);
      b = nb;
      pad = 2;
      break;
    }
    default: pad = m.width / 2 + 0.5;
  }
  b.x0 -= pad, b.y0 -= pad, b.x1 += pad, b.y1 += pad;
  const double bw = std::max(0.1, b.x1 - b.x0), bh = std::max(0.1, b.y1 - b.y0);
  auto X = [&](double x) { return num(x - b.x0); };
  auto Y = [&](double y) { return num(b.y1 - y); };
  const std::string rgb = rgb_nums(m.color);
  std::string cs = "/GS gs\n";
  std::string pagepts;  // pontos no espaço da página, para /InkList, /L…
  auto PG = [&](double x, double y) {
    double px, py;
    unmap(d, x / W, y / H, px, py);
    return num(px) + " " + num(py) + " ";
  };
  QH an = QH::newDictionary();
  auto border = [&]() { an.replaceKey("/BS", QH::parse("<< /W " + num(m.width) + " /S /S >>")); };
  const char* sub = "/Ink";
  bool multiply = false;
  switch (m.kind) {
    case 'H':
    case 'U':
    case 'S': {
      sub = m.kind == 'H' ? "/Highlight" : m.kind == 'U' ? "/Underline" : "/StrikeOut";
      std::string quads = "[";
      multiply = m.kind == 'H';
      cs += rgb + (m.kind == 'H' ? " rg\n" : " RG\n");
      for (size_t i = 0; i + 1 < P.size(); i += 2) {
        double x0 = std::min(P[i].first, P[i + 1].first), x1 = std::max(P[i].first, P[i + 1].first);
        double y0 = std::min(P[i].second, P[i + 1].second), y1 = std::max(P[i].second, P[i + 1].second), h = y1 - y0;
        quads += PG(x0, y0) + PG(x1, y0) + PG(x0, y1) + PG(x1, y1);
        if (m.kind == 'H') {
          // mesmo sentido em todos: a união é pintada uma vez só
          cs += X(x0) + " " + Y(y1) + " " + num(x1 - x0) + " " + num(h) + " re\n";
        } else {
          // sentido do texto na tela: "" normal, "v" desce, "^" sobe, "a" de ponta-cabeça
          // (a mesma conta está na prévia, annot_ui.rs: text_rule)
          const bool under = m.kind == 'U', vert = m.font == "v" || m.font == "^", inv = m.font == "v" || m.font == "a";
          double g = vert ? x1 - x0 : h;
          double t = under ? (inv ? g * 0.06 : g * 0.94) : (inv ? g * 0.44 : g * 0.56);
          cs += num(std::max(0.6, g * 0.065)) + " w ";
          if (vert) cs += X(x0 + t) + " " + Y(y0) + " m " + X(x0 + t) + " " + Y(y1) + " l S\n";
          else cs += X(x0) + " " + Y(y0 + t) + " m " + X(x1) + " " + Y(y0 + t) + " l S\n";
        }
      }
      if (m.kind == 'H') cs += "f\n";
      an.replaceKey("/QuadPoints", QH::parse(quads + "]"));
      break;
    }
    case 'I': {
      multiply = m.font == "m";
      cs += rgb + " RG 1 J 1 j " + num(m.width) + " w\n";
      std::string ink = "[[";
      for (size_t i = 0; i < P.size(); ++i) {
        cs += X(P[i].first) + " " + Y(P[i].second) + (i ? " l\n" : " m\n");
        ink += PG(P[i].first, P[i].second);
      }
      if (P.size() == 1) {  // um toque: ponto redondo
        cs += X(P[0].first + 0.01) + " " + Y(P[0].second) + " l\n";
        ink += PG(P[0].first + 0.01, P[0].second);
      }
      cs += "S\n";
      an.replaceKey("/InkList", QH::parse(ink + "]]"));
      border();
      break;
    }
    case 'L':
    case 'A': {
      sub = "/Line";
      auto [x0, y0] = P[0];
      auto [x1, y1] = P[1];
      double dx = x1 - x0, dy = y1 - y0, len = std::hypot(dx, dy), ex = x1, ey = y1;
      cs += rgb + " RG " + rgb + " rg 1 J 1 j " + num(m.width) + " w\n";
      if (m.kind == 'A' && len > 0.01) {
        // a mesma conta está na prévia (annot_ui.rs: arrow_head)
        double hl = std::min(m.width * 4.0 + 5, len), hw = hl * 0.42;
        dx /= len, dy /= len;
        ex = x1 - dx * hl * 0.8, ey = y1 - dy * hl * 0.8;
        double bx = x1 - dx * hl, by = y1 - dy * hl;
        cs += X(x1) + " " + Y(y1) + " m " + X(bx - dy * hw) + " " + Y(by + dx * hw) + " l " + X(bx + dy * hw) + " " + Y(by - dx * hw) + " l h f\n";
        an.replaceKey("/LE", QH::parse("[/None /ClosedArrow]"));
        an.replaceKey("/IC", QH::parse("[" + rgb + "]"));
      }
      cs += X(x0) + " " + Y(y0) + " m " + X(ex) + " " + Y(ey) + " l S\n";
      an.replaceKey("/L", QH::parse("[" + PG(x0, y0) + PG(x1, y1) + "]"));
      border();
      break;
    }
    case 'R':
    case 'E': {
      sub = m.kind == 'R' ? "/Square" : "/Circle";
      if (m.filled) {
        cs += rgb_nums(m.fill) + " rg\n";
        an.replaceKey("/IC", QH::parse("[" + rgb_nums(m.fill) + "]"));
      }
      cs += rgb + " RG " + num(m.width) + " w\n";
      double x0 = b.x0 + pad, y0 = b.y0 + pad, x1 = b.x1 - pad, y1 = b.y1 - pad;
      if (m.kind == 'R') cs += X(x0) + " " + Y(y1) + " " + num(x1 - x0) + " " + num(y1 - y0) + " re ";
      else cs += ellipse_path((x0 + x1) / 2 - b.x0, b.y1 - (y0 + y1) / 2, (x1 - x0) / 2, (y1 - y0) / 2);
      cs += m.filled ? "B\n" : "S\n";
      an.replaceKey("/RD", QH::parse("[" + num(pad) + " " + num(pad) + " " + num(pad) + " " + num(pad) + "]"));
      border();
      break;
    }
    case 'T': {
      sub = "/FreeText";
      cs += "BT\n" + rgb + " rg\n";
      double y = P[0].second + asc * size;
      for (auto& r : rows) {
        cs += "1 0 0 1 " + X(P[0].first) + " " + Y(y) + " Tm\n" + out.show(tf, r, size);
        y += lead * size;
      }
      cs += "ET\n";
      std::string plain;
      for (char c : m.text) {
        if (c == '\v') {
          if (!plain.empty() && plain.back() != ' ') plain += ' ';
        } else {
          plain += c == '\n' ? '\r' : c;
        }
      }
      an.replaceKey("/Contents", QH::newUnicodeString(plain));
      const char* f = tf.serif ? (tf.bold ? "TiBo" : "TiRo") : tf.family == "Liberation Mono" ? (tf.bold ? "CoBo" : "Cour") : (tf.bold ? "HeBo" : "Helv");
      an.replaceKey("/DA", QH::newString(rgb + " rg /" + std::string(f) + " " + num(size) + " Tf"));
      an.replaceKey("/BS", QH::parse("<< /W 0 >>"));
      an.replaceKey("/RD", QH::parse("[2 2 2 2]"));
      if (d.rot) an.replaceKey("/Rotate", QH::newInteger(d.rot));
      break;
    }
    case 'C':
    case 'X': {
      double x0 = b.x0 + pad, y0 = b.y0 + pad, w = b.x1 - b.x0 - 2 * pad, h = b.y1 - b.y0 - 2 * pad;
      std::vector<std::vector<std::pair<double, double>>> st;
      if (m.kind == 'C') st = {{{0.04, 0.56}, {0.36, 0.9}, {0.96, 0.1}}};
      else st = {{{0.06, 0.06}, {0.94, 0.94}}, {{0.94, 0.06}, {0.06, 0.94}}};
      cs += rgb + " RG 1 J 1 j " + num(m.width) + " w\n";
      std::string ink = "[";
      for (auto& l : st) {
        ink += "[";
        for (size_t i = 0; i < l.size(); ++i) {
          double x = x0 + l[i].first * w, y = y0 + l[i].second * h;
          cs += X(x) + " " + Y(y) + (i ? " l " : " m ");
          ink += PG(x, y);
        }
        ink += "]";
        cs += "S\n";
      }
      an.replaceKey("/InkList", QH::parse(ink + "]"));
      border();
      break;
    }
    case 'D': {
      sub = "/Circle";
      cs += rgb + " rg " + ellipse_path(bw / 2, bh / 2, (bw - 2 * pad) / 2, (bh - 2 * pad) / 2) + "f\n";
      an.replaceKey("/IC", QH::parse("[" + rgb + "]"));
      an.replaceKey("/BS", QH::parse("<< /W 0 >>"));
      break;
    }
  }
  for (char32_t c : out.missing) missing.insert(c);
  QH res = out.resources();
  QH gs = QH::parse("<< /Type /ExtGState /ca " + num(m.alpha) + " /CA " + num(m.alpha) + (multiply ? " /BM /Multiply" : "") + " /AIS false >>");
  QH gd = QH::newDictionary();
  gd.replaceKey("/GS", gs);
  res.replaceKey("/ExtGState", gd);
  double px0, py0, px1, py1;
  unmap(d, b.x0 / W, b.y0 / H, px0, py0);
  unmap(d, b.x1 / W, b.y1 / H, px1, py1);
  R r;
  r.add(px0, py0), r.add(px1, py1);
  an.replaceKey("/Type", QH::newName("/Annot"));
  an.replaceKey("/Subtype", QH::newName(sub));
  an.replaceKey("/Rect", rect_array(r));
  an.replaceKey("/F", QH::newInteger(4));  // sai na impressão
  an.replaceKey("/P", pg);
  if (m.kind != 'T') an.replaceKey("/C", QH::parse("[" + rgb + "]"));
  if (m.alpha < 1) an.replaceKey("/CA", QH::newReal(m.alpha, 3));
  an.replaceKey("/M", QH::newString(QUtil::qpdf_time_to_pdf_time(QUtil::get_current_qpdf_time())));
  static std::mt19937_64 rng{std::random_device{}()};
  char nm[40];
  std::snprintf(nm, sizeof nm, "filume-%016llx", (unsigned long long)rng());
  an.replaceKey("/NM", QH::newString(nm));
  an.replaceKey(kMarkKey, QH::newUnicodeString(place_sig(d, r) + ";" + line));
  QH ap = QH::newDictionary();
  ap.replaceKey("/N", form_xobject(s.q, cs, bw, bh, res, rot_matrix(d.rot)));
  an.replaceKey("/AP", ap);
  return s.q.makeIndirectObject(an);
}

void rebuild_annots(FlAnnot* a, int page) {
  std::set<QPDFObjGen> hide;
  std::vector<QH> direct;
  for (auto& f : a->foreign)
    if (f.page == page && f.hidden) {
      if (f.obj.isIndirect()) hide.insert(f.obj.getObjGen());
      QH pop = f.obj.getKey("/Popup");
      if (pop.isIndirect()) hide.insert(pop.getObjGen());
    }
  QH arr = QH::newArray();
  QH base = a->annots[(size_t)page];
  if (base.isArray())
    for (auto& an : base.aitems()) {
      // respostas a um comentário excluído saem junto
      QH irt = an.isDictionary() ? an.getKey("/IRT") : QH::newNull();
      if ((an.isIndirect() && hide.count(an.getObjGen())) || (irt.isIndirect() && hide.count(irt.getObjGen()))) continue;
      arr.appendItem(an);
    }
  QH pg = a->e->s.pages[(size_t)page];
  if (arr.getArrayNItems() > 0) pg.replaceKey("/Annots", arr);
  else pg.removeKey("/Annots");
}

void apply_value(FlAnnot* a, const std::string& name, const std::string& type, const std::string& value) {
  std::set<QPDFObjGen> nodes;
  for (auto& f : a->fields) {
    if (f.name != name || f.type != type) continue;
    bool first = !f.field.isIndirect() || nodes.insert(f.field.getObjGen()).second;
    if (type == "check" || type == "radio") {
      bool on = !value.empty() && f.on == value;
      f.widget.replaceKey("/AS", QH::newName(on ? "/" + f.on : "/Off"));
      if (first) f.field.replaceKey("/V", QH::newName(value.empty() ? "/Off" : "/" + value));
      continue;
    }
    if (first) {
      f.field.replaceKey("/V", QH::newUnicodeString(value));
      f.field.removeKey("/RV");
      if (type == "choice") {
        auto opts = options_of(f.field);
        QH idx = QH::newArray();
        for (size_t k = 0; k < opts.size(); ++k)
          if (opts[k].first == value) {
            idx.appendItem(QH::newInteger((long long)k));
            break;
          }
        if (idx.getArrayNItems()) f.field.replaceKey("/I", idx);
        else f.field.removeKey("/I");
      }
    }
    if (f.widget.hasKey("/V") && !(f.widget.isIndirect() && f.field.isIndirect() && f.widget.getObjGen() == f.field.getObjGen()))
      f.widget.removeKey("/V");
    text_field_ap(a, f, shown_value(f, value));
  }
}

// Põe as marcas nas páginas (linhas "pág \t marca") e lembra como desfazer.
struct PlacedMarks {
  Session& s;
  std::map<int, QH> before;
  std::set<char32_t> missing;
  explicit PlacedMarks(Session& ss) : s(ss) {}
  ~PlacedMarks() {
    for (auto& [p, an] : before) {
      if (an.isArray()) s.pages[(size_t)p].replaceKey("/Annots", an);
      else s.pages[(size_t)p].removeKey("/Annots");
    }
  }
  bool add(const char* marks, int only_page) {
    std::istringstream is(marks ? marks : "");
    for (std::string line; std::getline(is, line);) {
      size_t t = line.find('\t');
      AMark m;
      if (t == std::string::npos) continue;
      int page = std::atoi(line.substr(0, t).c_str());
      std::string spec = line.substr(t + 1);
      if (page < 0 || page >= (int)s.pages.size() || !parse_mark(spec, m)) {
        fl::set_error("Anotação inválida.");
        return false;
      }
      if (only_page >= 0 && page != only_page) continue;
      QH pg = s.pages[(size_t)page];
      if (!before.count(page)) {
        QH old = pg.getKey("/Annots");
        before[page] = old;
        QH arr = QH::newArray();
        if (old.isArray())
          for (auto& x : old.aitems()) arr.appendItem(x);
        pg.replaceKey("/Annots", arr);
      }
      pg.getKey("/Annots").appendItem(build_mark(s, page, m, spec, missing));
    }
    return true;
  }
};

bool removable(const std::string& st) {
  static const std::set<std::string> K{"Highlight", "Underline", "StrikeOut", "Squiggly", "Ink", "FreeText", "Line", "Square", "Circle",
                                       "Polygon", "PolyLine", "Text", "Stamp", "Caret"};
  return K.count(st) != 0;
}

}  // namespace

extern "C" {

FlAnnot* fl_annot_open(const char* path, const char* password) {
  FlEdit* e = fl_edit_open(path, password);
  if (!e) return nullptr;
  auto a = std::make_unique<FlAnnot>();
  a->e = e;
  Session& s = e->s;
  try {
    a->form_rebuilt = rebuild_acroform(s.q, s.pages);
    QH af = s.q.getRoot().getKey("/AcroForm");
    if (af.isDictionary()) {
      a->xfa = af.hasKey("/XFA");
      a->calc = af.getKey("/CO").isArray() && af.getKey("/CO").getArrayNItems() > 0;
      QH na = af.getKey("/NeedAppearances");
      a->need_ap = na.isBool() && na.getBoolValue();
    }
    for (int p = 0; p < (int)s.pages.size(); ++p) {
      QH pg = s.pages[(size_t)p];
      Disp d = disp_of(pg);
      QH arr = pg.getKey("/Annots"), keep = QH::newArray();
      if (arr.isArray())
        for (auto an : arr.aitems()) {
          if (!an.isDictionary()) continue;
          if (!an.isIndirect()) an = s.q.makeIndirectObject(an);
          std::string st = name_of(an.getKey("/Subtype"));
          QH mk = an.getKey(kMarkKey);
          if (mk.isString()) {
            std::string v = mk.getUTF8Value();
            size_t c = v.find(';');
            AMark m;
            if (c != std::string::npos && v.substr(0, c) == place_sig(d, rect_of(an)) && parse_mark(v.substr(c + 1), m)) {
              a->own.push_back({p, v.substr(c + 1)});
              a->stripped.insert(p);
              continue;
            }
          }
          keep.appendItem(an);
          if (st == "Widget") {
            AField f;
            f.page = p, f.widget = an, f.field = field_node(an);
            f.name = full_name(f.field);
            std::string ft = name_of(inh_key(an, "/FT"));
            QH ff = inh_key(an, "/Ff");
            f.ff = ff.isInteger() ? (int)ff.getIntValue() : 0;
            f.type = ft == "Tx" ? "text" : ft == "Ch" ? "choice" : ft == "Sig" ? "sig"
                     : ft == "Btn" ? ((f.ff & (1 << 16)) ? "button" : (f.ff & (1 << 15)) ? "radio" : "check") : "";
            if (f.type.empty()) continue;
            if (f.type == "check" || f.type == "radio") f.on = on_state(an);
            a->fields.push_back(f);
          } else if (removable(st)) {
            a->foreign.push_back({p, an, false});
          }
        }
      a->annots.push_back(keep);
      if (a->stripped.count(p)) rebuild_annots(a.get(), p);
    }
    for (auto& f : a->fields)
      if (f.type == "check" || f.type == "radio") ensure_button_ap(a.get(), f);
    a->xfa_only = a->xfa && a->fields.empty();
  } catch (std::exception& ex) {
    fl::set_error(std::string("Não foi possível ler o formulário e as anotações: ") + ex.what());
    return nullptr;
  }
  return a.release();
}

void fl_annot_close(FlAnnot* a) { delete a; }

char* fl_annot_info(FlAnnot* a) {
  if (!a) return nullptr;
  try {
    Session& s = a->e->s;
    std::string o = "D\t" + std::to_string((int)s.signed_doc) + "\t" + std::to_string((int)a->xfa) + "\t" + std::to_string((int)a->xfa_only) + "\t" +
                    std::to_string((int)a->calc) + "\t" + std::to_string((int)a->form_rebuilt) + "\n";
    for (int p : a->stripped) o += "C\t" + std::to_string(p) + "\n";
    for (auto& [p, m] : a->own) o += "M\t" + std::to_string(p) + "\t" + m + "\n";
    std::vector<Disp> disp;
    for (auto& pg : s.pages) disp.push_back(disp_of(pg));
    for (size_t k = 0; k < a->fields.size(); ++k) {
      auto& f = a->fields[k];
      int fl = (int)numv(f.widget.getKey("/F"), 0);
      if (fl & (2 | 32)) continue;  // oculto na tela
      R r = rect_of(f.widget);
      if (r.empty()) continue;
      std::string opts;
      if (f.type == "choice")
        for (auto& [e, t] : options_of(f.field)) opts += (opts.empty() ? "" : "\x1f") + e + "\x1e" + t;
      QH tu = inh_key(f.widget, "/TU");
      int ro = ((f.ff & 1) || (fl & 64)) ? 1 : 0;
      int maxlen = f.type == "text" ? (int)numv(inh_key(f.widget, "/MaxLen"), 0) : 0;
      QH da = inh_key(f.widget, "/DA");
      if (!da.isString() && s.q.getRoot().getKey("/AcroForm").isDictionary()) da = s.q.getRoot().getKey("/AcroForm").getKey("/DA");
      double size = 0;
      if (da.isString()) {
        std::istringstream is(da.getUTF8Value());
        std::string prev, t;
        while (is >> t) {
          if (t == "Tf") size = std::fabs(std::atof(prev.c_str()));
          prev = t;
        }
      }
      o += "F\t" + std::to_string(k) + "\t" + std::to_string(f.page) + "\t" + disp[(size_t)f.page].rect(r) + "\t" + f.type + "\t" + esc(f.name) + "\t" +
           esc(str_of(tu)) + "\t" + esc(field_value(f)) + "\t" + esc(opts) + "\t" + esc(f.on) + "\t" + std::to_string(ro) + "\t" +
           std::to_string(f.ff) + "\t" + std::to_string(maxlen) + "\t" + num(size) + "\n";
    }
    for (size_t k = 0; k < a->foreign.size(); ++k) {
      auto& f = a->foreign[k];
      R r = rect_of(f.obj);
      if (r.empty() || ((int)numv(f.obj.getKey("/F"), 0) & 2)) continue;
      o += "N\t" + std::to_string(k) + "\t" + std::to_string(f.page) + "\t" + disp[(size_t)f.page].rect(r) + "\t" + name_of(f.obj.getKey("/Subtype")) +
           "\t" + esc(str_of(f.obj.getKey("/Contents"))) + "\n";
    }
    return fl::dup_cstr(o);
  } catch (std::exception& ex) {
    fl::set_error(std::string("Falha ao ler o formulário: ") + ex.what());
    return nullptr;
  }
}

char* fl_annot_set_field(FlAnnot* a, int32_t id, const char* value) {
  if (!a || id < 0 || id >= (int32_t)a->fields.size() || !value) return nullptr;
  AField f = a->fields[(size_t)id];
  int fl = (int)numv(f.widget.getKey("/F"), 0);
  if ((f.ff & 1) || (fl & 64)) {
    fl::set_error("Este campo é somente leitura.");
    return nullptr;
  }
  if (f.type == "sig" || f.type == "button") {
    fl::set_error("Este tipo de campo não pode ser preenchido aqui.");
    return nullptr;
  }
  try {
    std::string v = value;
    if (f.type == "text") {
      int maxlen = (int)numv(inh_key(f.widget, "/MaxLen"), 0);
      std::u32string u = utf32(v);
      if (maxlen > 0 && (int)u.size() > maxlen) v = utf8(u.substr(0, (size_t)maxlen));
    } else if (f.type != "choice" && !v.empty()) {
      v = f.on;
    }
    auto it = a->orig.find(f.name);
    if (it == a->orig.end()) {
      FieldSnap sn;
      sn.value = field_value(f);
      // grupo: o valor é a opção marcada em qualquer dos quadradinhos
      for (auto& g : a->fields)
        if (g.name == f.name && g.type == f.type) {
          if ((f.type == "check" || f.type == "radio") && sn.value.empty()) sn.value = field_value(g);
          sn.dicts.push_back({g.widget, g.widget.shallowCopy()});
          sn.dicts.push_back({g.field, g.field.shallowCopy()});
        }
      it = a->orig.emplace(f.name, sn).first;
    }
    if (v == it->second.value) {  // de volta ao que era: devolve também a aparência original
      for (auto& [obj, copy] : it->second.dicts) {
        for (auto& k : QH(obj).getKeys())
          if (!QH(copy).hasKey(k)) QH(obj).removeKey(k);
        for (auto& k : QH(copy).getKeys()) QH(obj).replaceKey(k, QH(copy).getKey(k));
      }
      a->filled.erase(f.name);
    } else {
      apply_value(a, f.name, f.type, v);
      a->filled.insert(f.name);
    }
    std::set<int> pages;
    for (auto& g : a->fields)
      if (g.name == f.name) pages.insert(g.page);
    std::string o;
    for (int p : pages) o += "C\t" + std::to_string(p) + "\n";
    return fl::dup_cstr(o);
  } catch (std::exception& ex) {
    fl::set_error(std::string("Falha ao preencher o campo: ") + ex.what());
    return nullptr;
  }
}

int32_t fl_annot_hide(FlAnnot* a, int32_t id, int32_t hidden) {
  if (!a || id < 0 || id >= (int32_t)a->foreign.size()) return -1;
  try {
    a->foreign[(size_t)id].hidden = hidden != 0;
    rebuild_annots(a, a->foreign[(size_t)id].page);
    return a->foreign[(size_t)id].page;
  } catch (std::exception& ex) {
    fl::set_error(ex.what());
    return -1;
  }
}

uint8_t* fl_annot_page_pdf(FlAnnot* a, int32_t page, const char* marks, size_t* len) {
  if (len) *len = 0;
  if (!a) return nullptr;
  try {
    PlacedMarks pm(a->e->s);
    if (!pm.add(marks, page)) return nullptr;
    return fl_edit_page_pdf(a->e, page, len);
  } catch (std::exception& ex) {
    fl::set_error(std::string("Falha ao gerar a página: ") + ex.what());
    return nullptr;
  }
}

int32_t fl_annot_save(FlAnnot* a, const char* path, const char* marks, int32_t flatten, char** warn) {
  if (warn) *warn = nullptr;
  if (!a || !path) return 0;
  Session& s = a->e->s;
  try {
    PlacedMarks pm(s);
    if (!pm.add(marks, -1)) return 0;
    QH af = s.q.getRoot().getKey("/AcroForm");
    if (af.isDictionary() && !a->filled.empty()) {
      // o Acrobat mostraria os dados do XFA no lugar dos preenchidos
      if (af.hasKey("/XFA")) af.removeKey("/XFA");
    }
    if (af.isDictionary() && a->need_ap && (!a->filled.empty() || flatten)) {
      // sem depender de o leitor refazer as aparências
      for (auto& f : a->fields)
        if ((f.type == "text" || f.type == "choice") && !f.widget.getKey("/AP").isDictionary()) text_field_ap(a, f, shown_value(f, field_value(f)));
      af.removeKey("/NeedAppearances");
    }
    refresh_all(s);
    auto setup = [](QPDFWriter& w) {
      w.setObjectStreamMode(qpdf_o_preserve);
      w.setDecodeLevel(qpdf_dl_none);
      w.setCompressStreams(true);
    };
    if (flatten) {
      std::shared_ptr<Buffer> buf;
      {
        QPDFWriter w(s.q);
        w.setOutputMemory();
        w.setPreserveEncryption(false);
        w.setObjectStreamMode(qpdf_o_disable);
        w.setDecodeLevel(qpdf_dl_none);
        w.write();
        buf = w.getBufferSharedPointer();
      }
      QPDF q2;
      q2.setSuppressWarnings(true);
      q2.processMemoryFile("achatar", (const char*)buf->getBuffer(), buf->getSize());
      // links não têm aparência: ficam; os campos viram desenho da página
      QPDFPageDocumentHelper(q2).flattenAnnotations(0, an_invisible | an_hidden);
      QPDFWriter w(q2, path);
      setup(w);
      w.write();
    } else {
      QPDFWriter w(s.q, path);
      setup(w);
      w.write();
    }
    if (warn && !pm.missing.empty()) {
      std::string o;
      for (char32_t c : pm.missing) o += utf8(std::u32string(1, c));
      *warn = fl::dup_cstr(o);
    }
    return 1;
  } catch (std::exception& ex) {
    fl::set_error(std::string("Falha ao salvar: ") + ex.what());
    return 0;
  }
}

/* Caminho da fonte usada nas anotações de texto (a prévia usa a mesma). */
char* fl_annot_font(const char* font) {
  std::string f = font ? font : "";
  TextFont tf;
  if (f.rfind("serif", 0) == 0) tf.family = "Liberation Serif", tf.serif = true;
  if (f.rfind("mono", 0) == 0) tf.family = "Liberation Mono";
  size_t c = f.find(':');
  if (c != std::string::npos) tf.bold = f.find('b', c) != std::string::npos, tf.italic = f.find('i', c) != std::string::npos;
  const FaceInfo* fi = find_face(tf.family, tf.bold, tf.italic, tf.serif, nullptr);
  return fi && fi->index == 0 ? fl::dup_cstr(fi->path) : nullptr;
}

/* Refaz o /AcroForm de um PDF cujas páginas têm campos sem formulário. 1 = refeito, 0 = nada a fazer. */
int32_t fl_pdf_fix_forms(const char* path) {
  if (!path) return -1;
  try {
    std::vector<uint8_t> data;
    if (!fl::read_file(path, data)) return -1;
    QPDF q;
    q.setSuppressWarnings(true);
    q.processMemoryFile(path, (const char*)data.data(), data.size());
    std::vector<QH> pages;
    for (auto& p : QPDFPageDocumentHelper(q).getAllPages()) pages.push_back(p.getObjectHandle());
    if (!rebuild_acroform(q, pages)) return 0;
    std::string tmp = std::string(path) + ".fl-form";
    {
      QPDFWriter w(q, tmp.c_str());
      w.setObjectStreamMode(qpdf_o_preserve);
      w.setDecodeLevel(qpdf_dl_none);
      w.write();
    }
    std::vector<uint8_t> out;
    bool ok = fl::read_file(tmp, out) && !out.empty() && fl::write_file(path, out.data(), out.size());
    std::error_code ec;
    std::filesystem::remove(std::filesystem::u8path(tmp), ec);
    return ok ? 1 : -1;
  } catch (std::exception& ex) {
    fl::set_error(ex.what());
    return -1;
  }
}

}  // extern "C"

namespace fl {

// Cópia do PDF com os campos prontos para a cópia de páginas (ver tag_fields).
bool pdf_tag_fields(const std::vector<uint8_t>& in, const std::string& password, std::vector<uint8_t>& out) {
  try {
    QPDF q;
    q.setSuppressWarnings(true);
    q.processMemoryFile("pdf", (const char*)in.data(), in.size(), password.empty() ? nullptr : password.c_str());
    std::vector<QH> pages;
    for (auto& p : QPDFPageDocumentHelper(q).getAllPages()) pages.push_back(p.getObjectHandle());
    if (!tag_fields(q, pages)) return false;
    QPDFWriter w(q);
    w.setOutputMemory();
    w.setPreserveEncryption(false);
    w.setObjectStreamMode(qpdf_o_disable);
    w.setDecodeLevel(qpdf_dl_none);
    w.setStreamDataMode(qpdf_s_preserve);
    w.write();
    auto b = w.getBufferSharedPointer();
    out.assign(b->getBuffer(), b->getBuffer() + b->getSize());
    return true;
  } catch (std::exception&) {
    return false;
  }
}

}  // namespace fl
