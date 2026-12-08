// Objetos da página no editor: imagens, desenhos (vetores) e formas.
// Incluído no fim de edit.cpp (usa Session, analyze, Disp, capture/restore).
//
// Cada objeto editado vira um bloco autocontido do conteúdo:
//   /FiLumeObj /FlObN BDC q <CTM local desfeita> <estado> ... Q EMC
// O dicionário /FlObN (recursos /Properties) é imutável e guarda o conteúdo
// original (/In), a moldura original (/L: quadrado unitário -> página), a
// transformação aplicada (/P), recorte, transparência, ajustes e borda. Toda
// edição gera o bloco de novo a partir do original (sem perda acumulada); o
// "Redefinir" volta ao que estava no PDF.
//
// Objetos ainda não editados são achados pelo conteúdo: imagem (Do/inline,
// com o grupo q..Q que só a desenha), formulário (Do) e desenhos (caminhos
// pintados vizinhos, sem texto nem imagem entre eles). Linhas de tabela,
// sublinhados, marcadores de lista e fundos de página inteira ficam de fora.

namespace fl::edit {
namespace {

struct Tok {
  std::string op;
  mutable std::vector<QH> args;
};

class TokCollector : public QPDFObjectHandle::ParserCallbacks {
 public:
  std::vector<Tok> toks;
  void handleObject(QH o) override {
    if (o.isOperator()) {
      toks.push_back({o.getOperatorValue(), std::move(args_)});
      args_.clear();
    } else {
      args_.push_back(o);
    }
  }
  void handleEOF() override {}

 private:
  std::vector<QH> args_;
};

std::vector<Tok> page_tokens(QH pg) {
  TokCollector c;
  QPDFPageObjectHelper(pg).parseContents(&c);
  return std::move(c.toks);
}

std::vector<Tok> stream_tokens(QH st) {
  TokCollector c;
  if (st.isStream()) QH::parseContentStream(st, &c);
  return std::move(c.toks);
}

std::string tok_text(const Tok& t) {
  if (t.op == "BI") return "BI\n";
  std::string s;
  if (t.op == "EI") {
    std::string data = !t.args.empty() && t.args.back().isInlineImage() ? t.args.back().getInlineImageValue() : "";
    return data + "EI\n";
  }
  for (auto& a : t.args) s += a.unparse() + " ";
  if (t.op == "ID") return s + "ID ";
  return s + t.op + "\n";
}

std::string mstr(const M& m) {
  return num(m.a) + " " + num(m.b) + " " + num(m.c) + " " + num(m.d) + " " + num(m.e) + " " + num(m.f);
}
QH marr(const M& m) {
  QH a = QH::newArray();
  for (double v : {m.a, m.b, m.c, m.d, m.e, m.f}) a.appendItem(QH::newReal(v, 6));
  return a;
}
M arrm(QH a, M def = M{}) {
  if (!a.isArray() || a.getArrayNItems() != 6) return def;
  return M{numv(a.getArrayItem(0)), numv(a.getArrayItem(1)), numv(a.getArrayItem(2)),
           numv(a.getArrayItem(3)), numv(a.getArrayItem(4)), numv(a.getArrayItem(5))};
}
M minv(const M& m) {
  M r;
  if (!m.invert(r)) return M{};
  return r;
}
// quadrado unitário -> retângulo
M rect_map(const R& r) { return M{r.x1 - r.x0, 0, 0, r.y1 - r.y0, r.x0, r.y0}; }

struct Pt {
  double x, y;
};
std::array<Pt, 4> corners(const M& m) {  // (0,1) (1,1) (1,0) (0,0)
  std::array<Pt, 4> c{};
  m.apply(0, 1, c[0].x, c[0].y);
  m.apply(1, 1, c[1].x, c[1].y);
  m.apply(1, 0, c[2].x, c[2].y);
  m.apply(0, 0, c[3].x, c[3].y);
  return c;
}
R box_of(const M& m) {
  R r;
  for (auto& p : corners(m)) r.add(p.x, p.y);
  return r;
}
std::string poly(const M& m) {  // paralelogramo em coordenadas da página
  auto c = corners(m);
  return num(c[3].x) + " " + num(c[3].y) + " m " + num(c[2].x) + " " + num(c[2].y) + " l " + num(c[1].x) + " " +
         num(c[1].y) + " l " + num(c[0].x) + " " + num(c[0].y) + " l h\n";
}

std::string hex6(double r, double g, double b) {
  char buf[8];
  auto c = [](double v) { return (int)std::lround(std::clamp(v, 0.0, 1.0) * 255); };
  std::snprintf(buf, sizeof buf, "%02X%02X%02X", c(r), c(g), c(b));
  return buf;
}
bool parse_hex6(const std::string& s, double& r, double& g, double& b) {
  if (s.size() != 6) return false;
  unsigned v = 0;
  if (std::sscanf(s.c_str(), "%x", &v) != 1) return false;
  r = ((v >> 16) & 255) / 255.0, g = ((v >> 8) & 255) / 255.0, b = (v & 255) / 255.0;
  return true;
}
QH rgb_arr(double r, double g, double b) {
  QH a = QH::newArray();
  a.appendItem(QH::newReal(r, 4));
  a.appendItem(QH::newReal(g, 4));
  a.appendItem(QH::newReal(b, 4));
  return a;
}
bool arr_rgb(QH a, double& r, double& g, double& b) {
  if (!a.isArray() || a.getArrayNItems() != 3) return false;
  r = numv(a.getArrayItem(0)), g = numv(a.getArrayItem(1)), b = numv(a.getArrayItem(2));
  return true;
}
// cor aproximada (RGB) de um operador de cor gravado ("0.2 0.3 0.4 rg", "0 g", "/Cs1 cs 1 0 0 sc")
std::string color_hex(const std::string& op) {
  std::istringstream is(op);
  std::vector<double> v;
  std::string t, last;
  while (is >> t) {
    char* e = nullptr;
    double d = std::strtod(t.c_str(), &e);
    if (e && *e == 0)
      v.push_back(d);
    else {
      last = t;
      if (t != "sc" && t != "scn" && t != "SC" && t != "SCN" && t != "rg" && t != "RG" && t != "g" && t != "G" &&
          t != "k" && t != "K")
        v.clear();
    }
  }
  if (v.size() == 1) return hex6(v[0], v[0], v[0]);
  if (v.size() == 3) return hex6(v[0], v[1], v[2]);
  if (v.size() == 4) return hex6((1 - v[0]) * (1 - v[3]), (1 - v[1]) * (1 - v[3]), (1 - v[2]) * (1 - v[3]));
  return "-";
}

// ------------------------------------------------------------------ estado gráfico (para recriar o objeto)
struct OState {
  M ctm;
  R clip = big_rect();
  std::vector<std::string> clips;  // caminhos de recorte em coordenadas da página ("... W n")
  std::vector<R> clip_boxes;       // caixa de cada recorte (página)
  std::string fill = "0 g", stroke = "0 G", fill_cs, stroke_cs;
  std::map<std::string, std::string> misc;  // w J j M d ri i
  std::vector<std::string> gs;
  // estado inicial do objeto; recortes que contêm o objeto inteiro não cortam
  // nada e ficariam para trás ao mover, então saem
  std::string prefix(const R* raw = nullptr) const {
    std::string s;
    for (size_t k = 0; k < clips.size(); ++k) {
      if (raw && !raw->empty() && k < clip_boxes.size() && !clip_boxes[k].empty() && raw->inside(clip_boxes[k], 0.5)) continue;
      s += clips[k];
    }
    s += fill + "\n" + stroke + "\n";
    for (auto& [k, v] : misc) s += v + "\n";
    for (auto& g : gs) s += g + "\n";
    return s;
  }
};

const std::set<std::string>& path_ops() {
  static const std::set<std::string> s = {"m", "l", "c", "v", "y", "h", "re"};
  return s;
}
const std::set<std::string>& paint_ops() {
  static const std::set<std::string> s = {"S", "s", "f", "F", "f*", "B", "B*", "b", "b*", "n"};
  return s;
}
bool is_text_show(const std::string& op) { return op == "Tj" || op == "TJ" || op == "'" || op == "\""; }

// caminho atual em coordenadas da página (para recortes)
std::string page_path(const std::vector<Tok>& t, int from, int to, const M& ctm, R* box) {
  std::string s;
  for (int i = from; i <= to; ++i) {
    auto& k = t[(size_t)i];
    std::vector<double> v;
    for (auto& a : k.args) v.push_back(numv(a));
    auto pt = [&](double x, double y) {
      double px, py;
      ctm.apply(x, y, px, py);
      if (box) box->add(px, py);
      return num(px) + " " + num(py) + " ";
    };
    if (k.op == "re" && v.size() >= 4) {
      s += pt(v[0], v[1]) + "m " + pt(v[0] + v[2], v[1]) + "l " + pt(v[0] + v[2], v[1] + v[3]) + "l " +
           pt(v[0], v[1] + v[3]) + "l h ";
    } else if (k.op == "h") {
      s += "h ";
    } else if (path_ops().count(k.op)) {
      for (size_t j = 0; j + 1 < v.size(); j += 2) s += pt(v[j], v[j + 1]);
      s += k.op + " ";
    }
  }
  return s;
}

// ------------------------------------------------------------------ objetos
enum OKind { OK_IMAGE = 0, OK_INLINE = 1, OK_FORM = 2, OK_VECTOR = 3, OK_SHAPE = 4, OK_TBOX = 5 };
const char* kKindName[] = {"imagem", "imagem", "grupo", "desenho", "forma", "caixa"};

struct Obj {
  int kind = OK_VECTOR;
  int a = -1, b = -1;  // faixa de operadores (inclusive)
  std::vector<int> paints;
  M L;            // quadrado unitário -> página (moldura original, sem recorte)
  R vbox;         // caixa visível (página)
  std::string xname;  // recurso da imagem (/Im0)
  int pxw = 0, pxh = 0;
  bool mask = false;  // imagem-máscara (stencil)
  std::string fill = "-", stroke = "-";
  double lw = 0;
  bool has_fill = false, has_stroke = false;
  // embrulhado pelo FiLume
  bool ours = false;
  std::string pname;
  mutable QH props;
  std::string reason;
  // recorte retangular interno (imagens ainda não editadas), como o embrulho fará
  double cr0[4] = {0, 0, 1, 1};
  bool has_cr0 = false;
  R raw;  // caixa sem os recortes de fora
};

struct Paint {
  int op = -1, first = -1;
  int kind = 0;  // 0 caminho, 1 sh, 2 imagem, 3 inline, 4 formulário, 5 texto, 6 bloco nosso
  R box;
  bool fill = false, stroke = false;
  std::string fill_op, stroke_op;
  double lw = 0;
  M ctm;
  std::string xname;
  bool excluded = false;
  R raw;  // caixa sem os recortes
};

struct Scan {
  std::vector<Tok> toks;
  std::vector<int> qdepth, mdepth;  // profundidade antes de cada op (e uma posição extra no fim)
  std::vector<int> qmatch, mmatch;
  std::vector<int> encq;            // q aberto mais interno em cada op (-1)
  std::vector<Paint> paints;
  std::vector<Obj> objs;
  OState end_state;
  R crop;
  Disp disp;
};

QH page_res(QH pg) {
  QH r = pg.getKey("/Resources");
  return r.isDictionary() ? r : QH();
}
QH res_entry(QH res, const char* cat, const std::string& name) {
  if (!res.isDictionary()) return QH();
  QH c = res.getKey(cat);
  return c.isDictionary() ? c.getKey(name) : QH();
}

// Simula o conteúdo; `want` (opcional) recebe o estado antes dos ops pedidos.
R form_content_box(QH x, QH res);

void simulate(Scan& sc, QH res, std::map<int, OState>* want) {
  OState st;
  std::vector<OState> stack;
  int path_first = -1;
  bool clip_pending = false;
  auto& t = sc.toks;
  for (int i = 0; i < (int)t.size(); ++i) {
    if (want) {
      auto w = want->find(i);
      if (w != want->end()) w->second = st;
    }
    const Tok& k = t[(size_t)i];
    const std::string& op = k.op;
    auto arg = [&](size_t j) { return j < k.args.size() ? numv(k.args[j]) : 0.0; };
    std::string text_args;
    for (auto& a : k.args) text_args += a.unparse() + " ";
    if (path_ops().count(op)) {
      if (path_first < 0) path_first = i;
      continue;
    }
    if (op == "W" || op == "W*") {
      if (path_first < 0) path_first = i;
      clip_pending = true;
      continue;
    }
    if (paint_ops().count(op)) {
      R box;
      int first = path_first < 0 ? i : path_first;
      std::string pp = page_path(t, first, i - 1, st.ctm, &box);
      if (clip_pending) {
        st.clips.push_back(pp + (std::find_if(t.begin() + first, t.begin() + i, [](const Tok& x) { return x.op == "W*"; }) !=
                                    t.begin() + i
                                ? "W* n\n"
                                : "W n\n"));
        st.clip_boxes.push_back(box);
        if (!box.empty()) st.clip = inter(st.clip, box);
      }
      if (op != "n" && !box.empty() && !want) {
        Paint p;
        p.op = i, p.first = first, p.kind = 0;
        bool stroke = op == "S" || op == "s" || op == "B" || op == "B*" || op == "b" || op == "b*";
        bool fill = op != "S" && op != "s";
        double sc_ = std::sqrt(std::fabs(st.ctm.a * st.ctm.d - st.ctm.b * st.ctm.c));
        double lwv = 1;
        auto it = st.misc.find("w");
        if (it != st.misc.end()) lwv = std::strtod(it->second.c_str(), nullptr);
        p.lw = lwv * sc_;
        if (stroke) box.x0 -= p.lw / 2, box.y0 -= p.lw / 2, box.x1 += p.lw / 2, box.y1 += p.lw / 2;
        p.raw = box;
        p.box = inter(box, st.clip);
        p.fill = fill, p.stroke = stroke;
        p.fill_op = st.fill, p.stroke_op = st.stroke;
        p.ctm = st.ctm;
        if (!p.box.empty()) sc.paints.push_back(p);
      }
      path_first = -1;
      clip_pending = false;
      continue;
    }
    path_first = -1;
    clip_pending = false;
    if (op == "q") {
      stack.push_back(st);
    } else if (op == "Q") {
      if (!stack.empty()) st = stack.back(), stack.pop_back();
    } else if (op == "cm" && k.args.size() == 6) {
      st.ctm = M{arg(0), arg(1), arg(2), arg(3), arg(4), arg(5)} * st.ctm;
    } else if (op == "rg" || op == "g" || op == "k") {
      st.fill = text_args + op, st.fill_cs.clear();
    } else if (op == "cs") {
      st.fill_cs = text_args + "cs";
      st.fill = st.fill_cs;
    } else if (op == "sc" || op == "scn") {
      st.fill = (st.fill_cs.empty() ? "" : st.fill_cs + " ") + text_args + op;
    } else if (op == "RG" || op == "G" || op == "K") {
      st.stroke = text_args + op, st.stroke_cs.clear();
    } else if (op == "CS") {
      st.stroke_cs = text_args + "CS";
      st.stroke = st.stroke_cs;
    } else if (op == "SC" || op == "SCN") {
      st.stroke = (st.stroke_cs.empty() ? "" : st.stroke_cs + " ") + text_args + op;
    } else if (op == "w" || op == "J" || op == "j" || op == "M" || op == "d" || op == "ri" || op == "i") {
      st.misc[op] = text_args + op;
    } else if (op == "gs") {
      st.gs.push_back(text_args + op);
    } else if (!want && (op == "Do" && k.args.size() == 1 && k.args[0].isName())) {
      std::string n = k.args[0].getName();
      QH x = res_entry(res, "/XObject", n);
      std::string sub = x.isStream() && x.getDict().getKey("/Subtype").isName() ? x.getDict().getKey("/Subtype").getName() : "";
      Paint p;
      p.op = p.first = i;
      p.ctm = st.ctm;
      p.xname = n;
      if (sub == "/Image") {
        p.kind = 2;
        p.raw = box_of(st.ctm);
        p.box = inter(p.raw, st.clip);
      } else if (sub == "/Form") {
        p.kind = 4;
        R bb;
        QH b = x.getDict().getKey("/BBox");
        if (b.isArray() && b.getArrayNItems() == 4)
          bb.add(numv(b.getArrayItem(0)), numv(b.getArrayItem(1))), bb.add(numv(b.getArrayItem(2)), numv(b.getArrayItem(3)));
        M fm = arrm(x.getDict().getKey("/Matrix"));
        // o que o formulário desenha de fato (a /BBox costuma ser a página inteira)
        R cb = form_content_box(x, res);
        if (!cb.empty()) bb = inter(bb, cb);
        p.raw = transform(bb, fm * st.ctm);
        p.box = inter(p.raw, st.clip);
      } else {
        continue;
      }
      if (!p.box.empty()) sc.paints.push_back(p);
    } else if (!want && op == "EI") {
      Paint p;
      p.op = i;
      p.first = i;
      for (int j = i; j >= 0; --j)
        if (t[(size_t)j].op == "BI") {
          p.first = j;
          break;
        }
      p.kind = 3;
      p.ctm = st.ctm;
      p.raw = box_of(st.ctm);
      p.box = inter(p.raw, st.clip);
      if (!p.box.empty()) sc.paints.push_back(p);
    } else if (!want && op == "sh") {
      Paint p;
      p.op = p.first = i;
      p.kind = 1;
      p.ctm = st.ctm;
      p.box = inter(st.clip, sc.crop);
      p.raw = big_rect();  // sombreamento pinta o recorte inteiro
      if (!p.box.empty()) sc.paints.push_back(p);
    } else if (!want && is_text_show(op)) {
      Paint p;
      p.op = p.first = i;
      p.kind = 5;
      sc.paints.push_back(p);
    }
  }
  sc.end_state = st;
}

void depths(Scan& sc) {
  size_t n = sc.toks.size();
  sc.qdepth.assign(n + 1, 0);
  sc.mdepth.assign(n + 1, 0);
  sc.qmatch.assign(n, -1);
  sc.mmatch.assign(n, -1);
  sc.encq.assign(n, -1);
  std::vector<int> qs, ms;
  for (size_t i = 0; i < n; ++i) {
    sc.qdepth[i] = (int)qs.size();
    sc.mdepth[i] = (int)ms.size();
    sc.encq[i] = qs.empty() ? -1 : qs.back();
    const std::string& op = sc.toks[i].op;
    if (op == "q") qs.push_back((int)i);
    if (op == "Q" && !qs.empty()) {
      sc.qmatch[(size_t)qs.back()] = (int)i;
      sc.qmatch[i] = qs.back();
      qs.pop_back();
    }
    if (op == "BDC" || op == "BMC") ms.push_back((int)i);
    if (op == "EMC" && !ms.empty()) {
      sc.mmatch[(size_t)ms.back()] = (int)i;
      sc.mmatch[i] = ms.back();
      ms.pop_back();
    }
  }
  sc.qdepth[n] = (int)qs.size();
  sc.mdepth[n] = (int)ms.size();
}

// Caixa (espaço do formulário) do que o XObject de formulário pinta; vazia se só tiver texto.
R form_content_box(QH x, QH res) {
  static thread_local int depth = 0;
  if (depth > 3 || !x.isStream()) return R();
  QH fr = x.getDict().getKey("/Resources");
  if (!fr.isDictionary()) fr = res;
  ++depth;
  R box;
  try {
    Scan fs;
    fs.toks = stream_tokens(x);
    fs.crop = big_rect();
    depths(fs);
    simulate(fs, fr, nullptr);
    for (auto& p : fs.paints)
      if (p.kind != 5 && !p.box.empty() && p.box.x1 - p.box.x0 < 1e6) box.add(p.box);
  } catch (std::exception&) {
    box = R();
  }
  --depth;
  return box;
}

// [a, b] é balanceada (q/Q e marcação)
bool balanced(const Scan& sc, int a, int b) {
  if (a < 0 || b < a || b >= (int)sc.toks.size()) return false;
  int q0 = sc.qdepth[(size_t)a], m0 = sc.mdepth[(size_t)a];
  if (sc.qdepth[(size_t)b + 1] != q0 || sc.mdepth[(size_t)b + 1] != m0) return false;
  for (int i = a + 1; i <= b; ++i)
    if (sc.qdepth[(size_t)i] < q0 || sc.mdepth[(size_t)i] < m0) return false;
  return true;
}

// Expande [a,b] para os grupos q..Q que não desenham mais nada.
void grow_pure(const Scan& sc, int& a, int& b, const std::set<int>& own) {
  for (;;) {
    int qo = sc.encq[(size_t)a];
    if (qo < 0) return;
    int qc = sc.qmatch[(size_t)qo];
    if (qc < b) return;
    bool pure = true;
    for (auto& p : sc.paints)
      if (p.op > qo && p.op < qc && !own.count(p.op)) {
        pure = false;
        break;
      }
    // texto sem pintura (BT..ET vazio) também impede
    for (int i = qo; i <= qc && pure; ++i)
      if (sc.toks[(size_t)i].op == "BT" && (i < a || i > b)) pure = false;
    if (!pure || !balanced(sc, qo, qc)) return;
    a = qo, b = qc;
  }
}

// ops que não podem entrar no meio de um desenho
std::set<int> excluded_ops(Session& s, int page, const Scan& sc) {
  std::set<int> ex;
  auto an = analyze(s, page);
  // retângulos que o texto usa (sublinhados) andam com o parágrafo
  for (auto& b : an->blocks)
    for (int ri : b.rects) ex.insert(an->rects[(size_t)ri].paint_op);
  for (auto& L : an->lines)
    if (L.mpath >= 0 && L.mpath < (int)an->paths.size()) ex.insert(an->paths[(size_t)L.mpath].paint_op);
  // tabelas de verdade: texto em pelo menos duas células (eixos de gráfico e
  // fluxogramas também formam grades, mas são desenhos)
  std::vector<int> text_cells(an->tables.size(), 0);
  for (auto& ce : an->cells) {
    if (ce.table < 0) continue;
    for (auto& g : an->glyphs) {
      double cx = g.x + g.adv / 2, cy = g.y + 0.3 * g.size;
      if (cx > ce.box.x0 && cx < ce.box.x1 && cy > ce.box.y0 && cy < ce.box.y1) {
        text_cells[(size_t)ce.table]++;
        break;
      }
    }
  }
  for (auto& p : sc.paints) {
    if (p.kind != 0 && p.kind != 1) continue;
    for (size_t ti = 0; ti < an->tables.size(); ++ti)
      if (text_cells[ti] >= 2 && p.box.inside(an->tables[ti].box, 1.5)) ex.insert(p.op);
  }
  return ex;
}

QH props_of(QH res, const Tok& bdc) {
  if (bdc.args.size() != 2) return QH();
  QH d = bdc.args[1];
  if (d.isName()) d = res_entry(res, "/Properties", d.getName());
  return d.isDictionary() ? d : QH();
}

// moldura visível = recorte * L * P
M crop_map(QH props) {
  QH c = props.isDictionary() ? props.getKey("/Cr") : QH();
  if (!c.isArray() || c.getArrayNItems() != 4) return M{};
  double l = numv(c.getArrayItem(0)), b = numv(c.getArrayItem(1)), r = numv(c.getArrayItem(2)), t = numv(c.getArrayItem(3), 1);
  return M{r - l, 0, 0, t - b, l, b};
}
M visual_of(const Obj& o) {
  if (!o.ours) return o.has_cr0 ? M{o.cr0[2] - o.cr0[0], 0, 0, o.cr0[3] - o.cr0[1], o.cr0[0], o.cr0[1]} * o.L : o.L;
  return crop_map(o.props) * arrm(o.props.getKey("/L")) * arrm(o.props.getKey("/P"));
}

void image_info(QH x, Obj& o) {
  if (!x.isStream()) return;
  QH d = x.getDict();
  o.pxw = (int)numv(d.getKey("/Width"));
  o.pxh = (int)numv(d.getKey("/Height"));
  QH im = d.getKey("/ImageMask");
  o.mask = im.isBool() && im.getBoolValue();
}

// Gráficos e diagramas: um q..Q (ou /Figure BDC..EMC) só com desenhos e
// rótulos curtos vira um objeto só (como um gráfico do Word).
template <class InBlock>
void group_drawings(Session& s, int page, const Scan& sc, std::vector<Obj>& vec, const InBlock& in_block) {
  auto an = analyze(s, page);
  double page_area = (sc.crop.x1 - sc.crop.x0) * (sc.crop.y1 - sc.crop.y0);
  // faixa de operadores de cada parágrafo
  std::vector<std::pair<int, int>> brange(an->blocks.size(), {1 << 30, -1});
  for (size_t bi = 0; bi < an->blocks.size(); ++bi)
    for (int li : an->blocks[bi].lines)
      for (int gi : an->lines[(size_t)li].g) {
        int op = an->glyphs[(size_t)gi].op;
        brange[bi].first = std::min(brange[bi].first, op);
        brange[bi].second = std::max(brange[bi].second, op);
      }
  std::vector<std::pair<int, int>> cand;
  for (int i = 0; i < (int)sc.toks.size(); ++i) {
    auto& t = sc.toks[(size_t)i];
    if (t.op == "q" && sc.qmatch[(size_t)i] > i) cand.push_back({i, sc.qmatch[(size_t)i]});
    if ((t.op == "BDC" || t.op == "BMC") && !t.args.empty() && t.args[0].isName() && t.args[0].getName() == "/Figure" &&
        sc.mmatch[(size_t)i] > i)
      cand.push_back({i, sc.mmatch[(size_t)i]});
  }
  int done_to = -1;
  for (auto [a, b] : cand) {
    if (a <= done_to || !balanced(sc, a, b) || in_block(a)) continue;
    int nvec = 0;
    bool bad = false;
    R box, raw;
    std::string fill = "-", stroke = "-";
    double lw = 0;
    std::vector<int> paints;
    for (auto& p : sc.paints) {
      if (p.op < a || p.op > b) continue;
      if (p.kind == 5) continue;
      if (p.kind != 0 && p.kind != 1) { bad = true; break; }
      if (p.excluded || in_block(p.op)) { bad = true; break; }
      ++nvec;
      box.add(p.box);
      raw.add(p.raw);
      paints.push_back(p.op);
      if (p.fill && fill == "-") fill = color_hex(p.fill_op);
      if (p.stroke && stroke == "-") stroke = color_hex(p.stroke_op), lw = p.lw;
    }
    if (bad || nvec < 2 || box.empty()) continue;
    if ((box.x1 - box.x0) * (box.y1 - box.y0) > 0.6 * page_area) continue;
    // rótulos: poucos, inteiros dentro do grupo e perto do desenho
    R grow_box = box;
    double m = 40;
    grow_box.x0 -= m, grow_box.y0 -= m, grow_box.x1 += m, grow_box.y1 += m;
    int glyphs = 0;
    for (size_t bi = 0; bi < an->blocks.size() && !bad; ++bi) {
      auto [f, l] = brange[bi];
      if (l < 0 || l < a || f > b) continue;
      if (f < a || l > b) bad = true;  // parágrafo cortado pelo grupo
      else if (!an->blocks[bi].box.inside(grow_box, 0.5)) bad = true;
      for (int li : an->blocks[bi].lines) glyphs += (int)an->lines[(size_t)li].g.size();
    }
    if (bad || glyphs > 120) continue;
    for (auto& g : an->glyphs)
      if (g.op > a && g.op < b) {
        R gb{g.x, g.y + std::min(g.desc, 0.0), g.x + g.adv, g.y + std::max(g.asc, g.size * 0.7)};
        box.add(gb);
        raw.add(gb);
      }
    box = inter(box, sc.crop);
    if (box.empty()) continue;
    // substitui os desenhos soltos de dentro
    auto inner = [&](const Obj& o) { return o.kind == OK_VECTOR && o.a >= a && o.b <= b; };
    bool overlaps = false;
    for (auto& o : vec)
      if (!inner(o) && !(o.b < a || o.a > b)) overlaps = true;
    if (overlaps) continue;
    vec.erase(std::remove_if(vec.begin(), vec.end(), inner), vec.end());
    Obj o;
    o.kind = OK_VECTOR;
    o.a = a, o.b = b;
    o.paints = paints;
    o.vbox = box;
    o.raw = raw;
    o.fill = fill, o.stroke = stroke, o.lw = lw;
    o.has_fill = fill != "-", o.has_stroke = stroke != "-";
    vec.push_back(o);
    done_to = b;
  }
}

bool clip_crop(const Scan& sc, const Obj& o, std::map<int, OState>& w2, double cr[4], std::set<int>& drop);

std::shared_ptr<Scan> scan_objects(Session& s, int page) {
  auto sc = std::make_shared<Scan>();
  QH pg = s.pages[(size_t)page];
  sc->disp = disp_of(pg);
  sc->crop = sc->disp.crop;
  QH res = page_res(pg);
  sc->toks = page_tokens(pg);
  depths(*sc);
  simulate(*sc, res, nullptr);
  auto& t = sc->toks;
  // blocos do FiLume
  std::vector<std::pair<int, int>> blocks;
  for (int i = 0; i < (int)t.size(); ++i)
    if (t[(size_t)i].op == "BDC" && !t[(size_t)i].args.empty() && t[(size_t)i].args[0].isName() &&
        t[(size_t)i].args[0].getName() == "/FiLumeObj" && sc->mmatch[(size_t)i] > i) {
      int e = sc->mmatch[(size_t)i];
      QH pr = props_of(res, t[(size_t)i]);
      if (pr.isDictionary()) {
        Obj o;
        o.ours = true;
        o.props = pr;
        o.pname = t[(size_t)i].args[1].isName() ? t[(size_t)i].args[1].getName() : "";
        o.a = i, o.b = e;
        std::string k = pr.getKey("/K").isName() ? pr.getKey("/K").getName() : "/vec";
        o.kind = k == "/img" ? OK_IMAGE : k == "/inl" ? OK_INLINE : k == "/form" ? OK_FORM : k == "/shape" ? OK_SHAPE : k == "/tbox" ? OK_TBOX : OK_VECTOR;
        o.L = arrm(pr.getKey("/L"));
        o.vbox = inter(box_of(visual_of(o)), sc->crop);
        if (pr.getKey("/X").isName()) {
          o.xname = pr.getKey("/X").getName();
          std::string cur = pr.getKey("/Dst").isName() ? pr.getKey("/Dst").getName() : o.xname;
          image_info(res_entry(res, "/XObject", cur), o);
        }
        o.lw = numv(pr.getKey("/Lw"), 0);
        double r, g, b;
        if (arr_rgb(pr.getKey("/Fi"), r, g, b)) o.fill = hex6(r, g, b), o.has_fill = true;
        if (arr_rgb(pr.getKey("/Sk"), r, g, b)) o.stroke = hex6(r, g, b), o.has_stroke = true;
        if (o.kind == OK_VECTOR || o.kind == OK_FORM) {
          QH f0 = pr.getKey("/F0"), s0 = pr.getKey("/S0");
          if (!o.has_fill && f0.isString()) o.fill = f0.getStringValue(), o.has_fill = o.fill != "-";
          if (!o.has_stroke && s0.isString()) o.stroke = s0.getStringValue(), o.has_stroke = o.stroke != "-";
          if (o.lw <= 0) o.lw = numv(pr.getKey("/W0"), 0);
        }
        if (!o.vbox.empty()) sc->objs.push_back(o);
      }
      blocks.push_back({i, e});
    }
  auto in_block = [&](int op) {
    for (auto& bl : blocks)
      if (op >= bl.first && op <= bl.second) return true;
    return false;
  };
  std::set<int> ex = excluded_ops(s, page, *sc);
  double page_area = (sc->crop.x1 - sc->crop.x0) * (sc->crop.y1 - sc->crop.y0);
  auto area = [](const R& r) { return r.empty() ? 0.0 : (r.x1 - r.x0) * (r.y1 - r.y0); };
  for (auto& p : sc->paints) {
    if (in_block(p.op)) p.excluded = true;
    if ((p.kind == 0 || p.kind == 1) && (ex.count(p.op) || area(p.box) > 0.9 * page_area)) p.excluded = true;
    if (p.kind == 4 && area(p.box) > 0.9 * page_area) p.excluded = true;
  }
  if (std::getenv("FILUME_OBJ_DEBUG"))
    for (auto& p : sc->paints)
      std::fprintf(stderr, "paint k=%d first=%d op=%d [%.1f %.1f %.1f %.1f] ex=%d(%d) bal=%d %s\n", p.kind, p.first, p.op, p.box.x0, p.box.y0,
                   p.box.x1, p.box.y1, (int)p.excluded, (int)ex.count(p.op), (int)balanced(*sc, p.first, p.op),
                   sc->toks[(size_t)p.op].op.c_str());
  // candidatos
  std::vector<Obj> vec;
  Obj cur;
  bool open = false;
  auto close_cur = [&]() {
    if (!open) return;
    std::set<int> own(cur.paints.begin(), cur.paints.end());
    grow_pure(*sc, cur.a, cur.b, own);
    vec.push_back(cur);
    open = false;
  };
  for (size_t pi = 0; pi < sc->paints.size(); ++pi) {
    Paint& p = sc->paints[pi];
    if (p.excluded || p.kind == 5) {
      close_cur();
      continue;
    }
    if (p.kind == 2 || p.kind == 3 || p.kind == 4) {
      close_cur();
      Obj o;
      o.kind = p.kind == 2 ? OK_IMAGE : p.kind == 3 ? OK_INLINE : OK_FORM;
      o.a = p.first, o.b = p.op;
      o.paints = {p.op};
      o.xname = p.xname;
      o.L = p.kind == 4 ? rect_map(p.box) : p.ctm;
      o.vbox = inter(p.box, sc->crop);
      o.raw = p.raw;
      if (p.kind == 2) image_info(res_entry(res, "/XObject", p.xname), o);
      std::set<int> own{p.op};
      grow_pure(*sc, o.a, o.b, own);
      if (!o.vbox.empty() && balanced(*sc, o.a, o.b)) vec.push_back(o);
      continue;
    }
    // desenho: junta com o anterior se encostar e nada mais se meter
    R b = p.box;
    // a pintura com o seu grupo q..Q (se o grupo só tiver ela)
    int pa = p.first, pb = p.op;
    if (balanced(*sc, pa, pb)) grow_pure(*sc, pa, pb, std::set<int>{p.op});
    if (open) {
      R grown = cur.vbox;
      grown.x0 -= 2, grown.y0 -= 2, grown.x1 += 2, grown.y1 += 2;
      R u = cur.vbox;
      u.add(b);
      bool ok = grown.touches(b) && (balanced(*sc, cur.a, pb) || balanced(*sc, cur.a, p.op)) &&
                (area(u) < 0.6 * page_area || cur.paints.empty());
      if (ok) {
        cur.b = balanced(*sc, cur.a, pb) ? pb : p.op;
        cur.paints.push_back(p.op);
        cur.vbox = u;
        cur.raw.add(p.raw);
        if (p.fill && cur.fill == "-") cur.fill = color_hex(p.fill_op), cur.has_fill = true;
        if (p.stroke && cur.stroke == "-") cur.stroke = color_hex(p.stroke_op), cur.has_stroke = true, cur.lw = p.lw;
        continue;
      }
      close_cur();
    }
    cur = Obj();
    cur.kind = OK_VECTOR;
    cur.a = p.first, cur.b = p.op;
    if (!balanced(*sc, cur.a, cur.b)) continue;
    cur.a = pa, cur.b = pb;
    cur.paints = {p.op};
    cur.vbox = inter(b, sc->crop);
    cur.raw = p.raw;
    if (p.fill) cur.fill = color_hex(p.fill_op), cur.has_fill = true;
    if (p.stroke) cur.stroke = color_hex(p.stroke_op), cur.has_stroke = true, cur.lw = p.lw;
    open = !cur.vbox.empty();
  }
  close_cur();
  group_drawings(s, page, *sc, vec, in_block);
  // imagens com recorte retangular interno: a moldura mostrada é a recortada
  {
    std::map<int, OState> w2;
    for (auto& o : vec)
      if (o.kind == OK_IMAGE || o.kind == OK_INLINE)
        for (int i = o.a; i <= o.b; ++i)
          if (sc->toks[(size_t)i].op == "W" || sc->toks[(size_t)i].op == "W*") {
            for (int j = o.a; j <= o.b; ++j) w2[j] = OState();
            break;
          }
    if (!w2.empty()) {
      Scan t2;
      t2.toks = sc->toks;
      t2.crop = sc->crop;
      simulate(t2, res, &w2);
      for (auto& o : vec) {
        if (o.kind != OK_IMAGE && o.kind != OK_INLINE) continue;
        if (!w2.count(o.a)) continue;
        std::set<int> drop;
        o.has_cr0 = clip_crop(*sc, o, w2, o.cr0, drop);
      }
    }
  }
  for (auto& o : vec) {
    if (o.kind == OK_VECTOR) o.L = rect_map(o.vbox);
    if (o.mask) o.reason = "máscara";
    sc->objs.push_back(o);
  }
  std::sort(sc->objs.begin(), sc->objs.end(), [](const Obj& x, const Obj& y) { return x.a < y.a; });
  return sc;
}

// ------------------------------------------------------------------ moldura na tela
// página -> tela (pontos, y para baixo)
M disp_matrix(const Disp& d) {
  double u0, v0, u1, v1, u2, v2;
  d.map(0, 0, u0, v0);
  d.map(1, 0, u1, v1);
  d.map(0, 1, u2, v2);
  double W = d.W(), H = d.H();
  return M{(u1 - u0) * W, (v1 - v0) * H, (u2 - u0) * W, (v2 - v0) * H, u0 * W, v0 * H};
}

struct Frame {
  double cx = 0, cy = 0, w = 0, h = 0, rot = 0;
  bool flip = false;
};

Frame frame_of(const M& unit_to_page, const Disp& d) {
  M A = unit_to_page * disp_matrix(d);
  Frame f;
  double ax = A.a, ay = A.b, bx = A.c, by = A.d;  // eixos u e v na tela
  A.apply(0.5, 0.5, f.cx, f.cy);
  f.w = std::hypot(ax, ay);
  f.h = std::hypot(bx, by);
  double cross = ax * by - ay * bx;
  f.flip = cross > 0;  // normal: v aponta para cima (cross < 0 com y para baixo)
  double ang = f.flip ? std::atan2(-ay, -ax) : std::atan2(ay, ax);
  f.rot = ang * 180 / 3.14159265358979323846;
  return f;
}

M frame_matrix(const Frame& f, const Disp& d) {  // quadrado unitário -> página
  double r = f.rot * 3.14159265358979323846 / 180, c = std::cos(r), s = std::sin(r);
  double sx = f.flip ? -1 : 1;
  // tela: T(u,v) = centro + Rot * (sx*w*(u-0.5), -h*(v-0.5))
  double ux = c * sx * f.w, uy = s * sx * f.w;
  double vx = s * f.h, vy = -c * f.h;  // Rot*(0,-h)
  M T{ux, uy, vx, vy, f.cx - 0.5 * ux - 0.5 * vx, f.cy - 0.5 * uy - 0.5 * vy};
  return T * minv(disp_matrix(d));
}

// ------------------------------------------------------------------ recursos
std::string fresh_name(QH dict, const std::string& prefix, int& counter) {
  for (;;) {
    std::string n = "/" + prefix + std::to_string(++counter);
    if (!dict.isDictionary() || !dict.hasKey(n)) return n;
  }
}
QH ensure_res(Session& s, QH pg) {
  QH r = pg.getKey("/Resources");
  if (!r.isDictionary()) {
    r = QH::newDictionary();
    pg.replaceKey("/Resources", r);
  }
  (void)s;
  return r;
}
QH ensure_sub(QH res, const char* cat) {
  QH c = res.getKey(cat);
  if (!c.isDictionary()) {
    c = QH::newDictionary();
    res.replaceKey(cat, c);
  }
  return c;
}
// objetos a guardar para desfazer
std::vector<QH> res_objs(QH pg) {
  std::vector<QH> v;
  QH r = pg.getKey("/Resources");
  if (r.isDictionary()) {
    v.push_back(r);
    for (const char* c : {"/XObject", "/Properties", "/ExtGState", "/Font", "/ColorSpace", "/Pattern", "/Shading"})
      if (r.getKey(c).isDictionary()) v.push_back(r.getKey(c));
  }
  return v;
}

// ------------------------------------------------------------------ imagens novas
// orientação EXIF de um JPEG (1 = normal)
int exif_orientation(const std::vector<uint8_t>& d) {
  size_t i = 2;
  while (i + 4 < d.size() && d[0] == 0xFF && d[1] == 0xD8) {
    if (d[i] != 0xFF) return 1;
    int mk = d[i + 1];
    size_t len = ((size_t)d[i + 2] << 8) | d[i + 3];
    if (mk == 0xE1 && i + 10 < d.size() && std::memcmp(&d[i + 4], "Exif\0\0", 6) == 0) {
      size_t t = i + 10;
      if (t + 8 > d.size()) return 1;
      bool le = d[t] == 'I';
      auto u16 = [&](size_t p) -> unsigned { return p + 1 < d.size() ? (le ? d[p] | (d[p + 1] << 8) : (d[p] << 8) | d[p + 1]) : 0; };
      auto u32 = [&](size_t p) -> size_t {
        return p + 3 < d.size() ? (le ? (size_t)d[p] | ((size_t)d[p + 1] << 8) | ((size_t)d[p + 2] << 16) | ((size_t)d[p + 3] << 24)
                                      : ((size_t)d[p] << 24) | ((size_t)d[p + 1] << 16) | ((size_t)d[p + 2] << 8) | d[p + 3])
                                : 0;
      };
      size_t ifd = t + u32(t + 4);
      unsigned n = u16(ifd);
      for (unsigned k = 0; k < n && k < 200; ++k) {
        size_t e = ifd + 2 + k * 12;
        if (u16(e) == 0x0112) return (int)u16(e + 8);
      }
      return 1;
    }
    if (mk == 0xDA || mk == 0xD9) return 1;
    i += 2 + len;
  }
  return 1;
}

// dimensões e componentes do quadro SOF de um JPEG
bool jpeg_sof(const std::vector<uint8_t>& d, int& w, int& h, int& comps, bool& adobe) {
  adobe = false;
  if (d.size() < 4 || d[0] != 0xFF || d[1] != 0xD8) return false;
  size_t i = 2;
  while (i + 9 < d.size()) {
    if (d[i] != 0xFF) return false;
    int mk = d[i + 1];
    size_t len = ((size_t)d[i + 2] << 8) | d[i + 3];
    if (mk == 0xEE) adobe = true;
    if ((mk >= 0xC0 && mk <= 0xCF) && mk != 0xC4 && mk != 0xC8 && mk != 0xCC) {
      h = (d[i + 5] << 8) | d[i + 6];
      w = (d[i + 7] << 8) | d[i + 8];
      comps = d[i + 9];
      return w > 0 && h > 0;
    }
    i += 2 + len;
  }
  return false;
}

// RGBA girado/espelhado conforme a orientação EXIF
void apply_orientation(std::vector<uint8_t>& px, int& w, int& h, int o) {
  if (o <= 1 || o > 8) return;
  bool swap = o >= 5;
  int nw = swap ? h : w, nh = swap ? w : h;
  std::vector<uint8_t> out((size_t)nw * nh * 4);
  for (int y = 0; y < h; ++y)
    for (int x = 0; x < w; ++x) {
      int X = x, Y = y;
      switch (o) {
        case 2: X = w - 1 - x, Y = y; break;
        case 3: X = w - 1 - x, Y = h - 1 - y; break;
        case 4: X = x, Y = h - 1 - y; break;
        case 5: X = y, Y = x; break;
        case 6: X = h - 1 - y, Y = x; break;
        case 7: X = h - 1 - y, Y = w - 1 - x; break;
        case 8: X = y, Y = w - 1 - x; break;
      }
      std::memcpy(&out[((size_t)Y * nw + X) * 4], &px[((size_t)y * w + x) * 4], 4);
    }
  px.swap(out);
  w = nw, h = nh;
}

// XObject de imagem a partir de um arquivo (JPEG sem recompressão quando possível).
QH image_from_file(Session& s, const std::string& path, int& w, int& h) {
  std::vector<uint8_t> data;
  if (!fl::read_file(path, data)) throw std::runtime_error("Não foi possível ler " + fl::file_name_of(path) + ".");
  int comps = 0;
  bool adobe = false;
  if (jpeg_sof(data, w, h, comps, adobe) && (comps == 1 || comps == 3 || comps == 4) && exif_orientation(data) == 1) {
    QH st = s.q.newStream();
    st.replaceStreamData(std::string((const char*)data.data(), data.size()), QH::newName("/DCTDecode"), QH::newNull());
    QH d = st.getDict();
    d.replaceKey("/Type", QH::newName("/XObject"));
    d.replaceKey("/Subtype", QH::newName("/Image"));
    d.replaceKey("/Width", QH::newInteger(w));
    d.replaceKey("/Height", QH::newInteger(h));
    d.replaceKey("/BitsPerComponent", QH::newInteger(8));
    d.replaceKey("/ColorSpace", QH::newName(comps == 1 ? "/DeviceGray" : comps == 3 ? "/DeviceRGB" : "/DeviceCMYK"));
    if (comps == 4 && adobe) d.replaceKey("/Decode", QH::parse("[1 0 1 0 1 0 1 0]"));
    return st;
  }
  FlImage* img = fl_image_load(path.c_str());
  if (!img) {
    const char* er = fl_last_error();
    throw std::runtime_error(er && *er ? er : "Imagem inválida.");
  }
  w = fl_image_width(img), h = fl_image_height(img);
  std::vector<uint8_t> px(fl_image_pixels(img), fl_image_pixels(img) + (size_t)w * h * 4);
  fl_image_free(img);
  if (comps) apply_orientation(px, w, h, exif_orientation(data));
  bool alpha = false;
  for (size_t i = 3; i < px.size(); i += 4)
    if (px[i] != 255) {
      alpha = true;
      break;
    }
  std::string rgb((size_t)w * h * 3, '\0'), a;
  if (alpha) a.resize((size_t)w * h);
  for (size_t i = 0, n = (size_t)w * h; i < n; ++i) {
    rgb[i * 3] = (char)px[i * 4], rgb[i * 3 + 1] = (char)px[i * 4 + 1], rgb[i * 3 + 2] = (char)px[i * 4 + 2];
    if (alpha) a[i] = (char)px[i * 4 + 3];
  }
  std::string enc;
  bool photo = comps > 0;  // veio de um JPEG (girado): continua JPEG
  QH st = s.q.newStream();
  if (photo && fl::codec::jpeg((const uint8_t*)rgb.data(), w, h, 3, 92, enc)) {
    st.replaceStreamData(enc, QH::newName("/DCTDecode"), QH::newNull());
  } else {
    if (!fl::codec::deflate((const uint8_t*)rgb.data(), rgb.size(), enc)) throw std::runtime_error("Falha ao compactar a imagem.");
    st.replaceStreamData(enc, QH::newName("/FlateDecode"), QH::newNull());
  }
  QH d = st.getDict();
  d.replaceKey("/Type", QH::newName("/XObject"));
  d.replaceKey("/Subtype", QH::newName("/Image"));
  d.replaceKey("/Width", QH::newInteger(w));
  d.replaceKey("/Height", QH::newInteger(h));
  d.replaceKey("/BitsPerComponent", QH::newInteger(8));
  d.replaceKey("/ColorSpace", QH::newName("/DeviceRGB"));
  if (alpha) {
    std::string ea;
    fl::codec::deflate((const uint8_t*)a.data(), a.size(), ea);
    QH sm = s.q.newStream();
    sm.replaceStreamData(ea, QH::newName("/FlateDecode"), QH::newNull());
    QH md = sm.getDict();
    md.replaceKey("/Type", QH::newName("/XObject"));
    md.replaceKey("/Subtype", QH::newName("/Image"));
    md.replaceKey("/Width", QH::newInteger(w));
    md.replaceKey("/Height", QH::newInteger(h));
    md.replaceKey("/BitsPerComponent", QH::newInteger(8));
    md.replaceKey("/ColorSpace", QH::newName("/DeviceGray"));
    d.replaceKey("/SMask", sm);
  }
  return st;
}

// número de componentes e se o espaço é subtrativo (tinta)
int cs_comps(QH cs, bool& subtractive, bool& indexed) {
  subtractive = false, indexed = false;
  if (cs.isName()) {
    std::string n = cs.getName();
    if (n == "/DeviceGray" || n == "/CalGray" || n == "/G") return 1;
    if (n == "/DeviceRGB" || n == "/CalRGB" || n == "/RGB") return 3;
    if (n == "/DeviceCMYK" || n == "/CMYK") return subtractive = true, 4;
    return 0;
  }
  if (cs.isArray() && cs.getArrayNItems() >= 1 && cs.getArrayItem(0).isName()) {
    std::string n = cs.getArrayItem(0).getName();
    if (n == "/ICCBased" && cs.getArrayNItems() >= 2 && cs.getArrayItem(1).isStream()) {
      int k = (int)numv(cs.getArrayItem(1).getDict().getKey("/N"), 3);
      if (k == 4) subtractive = true;
      return k;
    }
    if (n == "/CalRGB") return 3;
    if (n == "/CalGray") return 1;
    if (n == "/Indexed" || n == "/I") return indexed = true, 1;
    if (n == "/Separation") return subtractive = true, 1;
    if (n == "/DeviceN" && cs.getArrayNItems() >= 2 && cs.getArrayItem(1).isArray())
      return subtractive = true, cs.getArrayItem(1).getArrayNItems();
  }
  return 0;
}

// Cópia da imagem com brilho/contraste (por /Decode, ou na paleta das indexadas).
QH adjusted_image(Session& s, QH src, double bright, double contrast) {
  if (!src.isStream()) throw std::runtime_error("Imagem não encontrada.");
  QH sd = src.getDict();
  QH im = sd.getKey("/ImageMask");
  if (im.isBool() && im.getBoolValue()) throw std::runtime_error("Esta imagem é uma máscara de uma cor só; brilho e contraste não se aplicam.");
  double c = contrast >= 0 ? 1 + 3 * contrast : 1 + contrast;
  double sh = bright * 0.5;
  auto f = [&](double x, bool sub) { return (x - 0.5) * c + 0.5 + (sub ? -sh : sh); };
  QH ns = s.q.newStream();
  ns.replaceStreamData(src.getRawStreamData(), sd.getKey("/Filter"), sd.getKey("/DecodeParms"));
  QH nd = ns.getDict();
  for (auto& k : sd.getKeys())
    if (k != "/Length" && k != "/Filter" && k != "/DecodeParms") nd.replaceKey(k, sd.getKey(k));
  bool sub = false, indexed = false;
  QH cs = sd.getKey("/ColorSpace");
  int n = cs_comps(cs, sub, indexed);
  if (indexed) {
    // paleta: [/Indexed base hival lookup]
    QH base = cs.getArrayItem(1);
    bool bsub = false, bidx = false;
    int bn = cs_comps(base, bsub, bidx);
    QH lk = cs.getArrayItem(3);
    std::string tab;
    if (lk.isStream()) {
      auto buf = lk.getStreamData(qpdf_dl_generalized);
      tab.assign((const char*)buf->getBuffer(), buf->getSize());
    } else if (lk.isString()) {
      tab = lk.getStringValue();
    }
    if (bn <= 0 || tab.empty()) throw std::runtime_error("Paleta da imagem não suportada.");
    for (size_t i = 0; i < tab.size(); ++i) {
      double v = (unsigned char)tab[i] / 255.0;
      tab[i] = (char)std::lround(std::clamp(f(v, bsub), 0.0, 1.0) * 255);
    }
    QH ncs = QH::newArray();
    ncs.appendItem(cs.getArrayItem(0));
    ncs.appendItem(base);
    ncs.appendItem(cs.getArrayItem(2));
    ncs.appendItem(QH::newString(tab));
    nd.replaceKey("/ColorSpace", ncs);
    return ns;
  }
  if (n <= 0) {
    // JPEG sem espaço declarado (JPX etc.): tenta pelo número de componentes do JPEG
    throw std::runtime_error("O espaço de cor desta imagem não permite ajustar brilho e contraste.");
  }
  QH dec = sd.getKey("/Decode");
  QH nd2 = QH::newArray();
  for (int i = 0; i < n; ++i) {
    double d0 = 0, d1 = 1;
    if (dec.isArray() && dec.getArrayNItems() >= 2 * n) d0 = numv(dec.getArrayItem(2 * i)), d1 = numv(dec.getArrayItem(2 * i + 1));
    nd2.appendItem(QH::newReal(f(d0, sub), 4));
    nd2.appendItem(QH::newReal(f(d1, sub), 4));
  }
  nd.replaceKey("/Decode", nd2);
  return ns;
}

QH ext_gstate(Session& s, QH res, const std::map<std::string, QH>& kv, std::string& name) {
  QH eg = ensure_sub(res, "/ExtGState");
  // reaproveita um igual
  for (auto& k : eg.getKeys()) {
    QH g = eg.getKey(k);
    if (!g.isDictionary() || k.rfind("/FlGs", 0) != 0) continue;
    bool same = g.getKeys().size() == kv.size() + 1;
    for (auto [kk, vv] : kv) same = same && g.hasKey(kk) && g.getKey(kk).unparse() == vv.unparse();
    if (same) {
      name = k;
      return g;
    }
  }
  QH g = QH::newDictionary();
  g.replaceKey("/Type", QH::newName("/ExtGState"));
  for (auto& [kk, vv] : kv) g.replaceKey(kk, vv);
  name = fresh_name(eg, "FlGs", s.counter);
  eg.replaceKey(name, s.q.makeIndirectObject(g));
  return g;
}

// identificador de objeto: único também entre sessões (o arquivo salvo guarda os /Id)
long long new_id(Session& s) {
  using namespace std::chrono;
  long long t = duration_cast<microseconds>(system_clock::now().time_since_epoch()).count() % 1000000000000LL;
  return t * 100 + (++s.counter % 100);
}

// ------------------------------------------------------------------ geração do bloco
struct ObjSpec {
  bool has_frame = false;
  Frame frame;
  bool has_crop = false;
  double crop[4] = {0, 0, 1, 1};
  double alpha = -1;
  std::string mode;  // "", normal, cinza, sepia, pb
  bool has_adj = false;
  double bright = 0, contrast = 0;
  double bw = -1;
  std::string bcolor;
  std::string fill, stroke;  // RRGGBB, "-" (nenhum), "" (sem mudança), "=" (original)
  double lw = -1;
  int dash = -1;
  std::string z;
  bool del = false;
  std::string replace;
  bool reset = false;
  std::string wrap;  // frente, atras, quadrado, justo, acima_abaixo
  double wdist = -1;
};

ObjSpec parse_obj_spec(const std::string& text) {
  ObjSpec sp;
  std::istringstream is(text);
  std::string line;
  while (std::getline(is, line)) {
    auto f = split_tabs(line);
    if (f.empty() || f[0].empty()) continue;
    auto d = [&](size_t i, double def = 0) { return i < f.size() ? std::strtod(f[i].c_str(), nullptr) : def; };
    const std::string& k = f[0];
    if (k == "F" && f.size() >= 7) {
      sp.has_frame = true;
      sp.frame = Frame{d(1), d(2), d(3), d(4), d(5), d(6) != 0};
    } else if (k == "C" && f.size() >= 5) {
      sp.has_crop = true;
      for (int i = 0; i < 4; ++i) sp.crop[i] = std::clamp(d((size_t)i + 1), 0.0, 1.0);
    } else if (k == "A") {
      sp.alpha = std::clamp(d(1, 1), 0.0, 1.0);
    } else if (k == "M" && f.size() >= 2) {
      sp.mode = f[1];
    } else if (k == "L" && f.size() >= 3) {
      sp.has_adj = true;
      sp.bright = std::clamp(d(1), -1.0, 1.0);
      sp.contrast = std::clamp(d(2), -1.0, 1.0);
    } else if (k == "B" && f.size() >= 2) {
      sp.bw = std::max(0.0, d(1));
      sp.bcolor = f.size() >= 3 ? f[2] : "000000";
    } else if (k == "P" && f.size() >= 2) {
      sp.fill = f[1];
    } else if (k == "S" && f.size() >= 2) {
      sp.stroke = f[1];
    } else if (k == "W") {
      sp.lw = std::max(0.0, d(1));
    } else if (k == "D") {
      sp.dash = (int)d(1);
    } else if (k == "Z" && f.size() >= 2) {
      sp.z = f[1];
    } else if (k == "X") {
      sp.del = true;
    } else if (k == "I" && f.size() >= 2) {
      sp.replace = unesc(f[1]);
    } else if (k == "0") {
      sp.reset = true;
    } else if (k == "R" && f.size() >= 2) {
      sp.wrap = f[1];
      if (f.size() >= 3) sp.wdist = std::clamp(d(2), 0.0, 144.0);
    }
  }
  return sp;
}

// Dicionário inicial de um objeto ainda não editado.
// Recortes retangulares alinhados à imagem dentro da faixa do objeto viram
// recorte da moldura (frações em cr); devolve os ops que somem do conteúdo.
bool clip_crop(const Scan& sc, const Obj& o, std::map<int, OState>& w2, double cr[4], std::set<int>& drop) {
  bool crop_from_clip = false;
  M invL = minv(o.L);
    int pf = -1;
    std::vector<std::pair<int, int>> clip_seqs;
    for (int i = o.a; i <= o.b; ++i) {
      const std::string& op = sc.toks[(size_t)i].op;
      if (path_ops().count(op) || op == "W" || op == "W*") {
        if (pf < 0) pf = i;
        continue;
      }
      if (op == "n" && pf >= 0) {
        bool w = false;
        for (int j = pf; j < i; ++j) w = w || sc.toks[(size_t)j].op == "W" || sc.toks[(size_t)j].op == "W*";
        if (w) clip_seqs.push_back({pf, i});
      }
      pf = -1;
    }
    for (auto& [a0, a1] : clip_seqs) {
      R box;
      page_path(sc.toks, a0, a1 - 1, w2[a0].ctm, &box);
      // só retângulos alinhados à imagem
      bool rect = true;
      int segs = 0;
      for (int j = a0; j < a1; ++j) {
        auto& op = sc.toks[(size_t)j].op;
        if (op == "c" || op == "v" || op == "y") rect = false;
        if (op == "re") ++segs;
      }
      R u = transform(box, invL);
      if (!rect || segs != 1 || box.empty()) continue;
      // o retângulo precisa ser o mesmo no espaço da imagem (sem giro relativo)
      double tx, ty;
      invL.apply(box.x0, box.y0, tx, ty);
      if (std::fabs(o.L.b) > 1e-6 || std::fabs(o.L.c) > 1e-6) continue;
      cr[0] = std::max(cr[0], u.x0), cr[1] = std::max(cr[1], u.y0), cr[2] = std::min(cr[2], u.x1), cr[3] = std::min(cr[3], u.y1);
      crop_from_clip = true;
      for (int j = a0; j <= a1; ++j) drop.insert(j);
    }
    if (cr[2] <= cr[0] || cr[3] <= cr[1]) {
      crop_from_clip = false;
      drop.clear();
      cr[0] = cr[1] = 0, cr[2] = cr[3] = 1;
    }
  return crop_from_clip;
}

QH wrap_props(Session& s, Scan& sc, const Obj& o, QH res) {
  std::map<int, OState> want{{o.a, OState()}};
  Scan tmp;
  tmp.toks = sc.toks;
  tmp.crop = sc.crop;
  simulate(tmp, res, &want);
  const OState& st = want[o.a];
  // conteúdo original; imagens: recortes retangulares internos viram recorte da moldura
  std::string inner;
  double cr[4] = {0, 0, 1, 1};
  bool crop_from_clip = false;
  M invL = minv(o.L);
  bool axis = o.kind == OK_IMAGE || o.kind == OK_INLINE;
  if (axis) {
    // estado dentro do grupo para saber a CTM de cada recorte
    std::map<int, OState> w2;
    for (int i = o.a; i <= o.b; ++i) w2[i] = OState();
    Scan t2;
    t2.toks = sc.toks;
    t2.crop = sc.crop;
    simulate(t2, res, &w2);
    std::set<int> drop;
    crop_from_clip = clip_crop(sc, o, w2, cr, drop);
    for (int i = o.a; i <= o.b; ++i)
      if (!drop.count(i)) inner += tok_text(sc.toks[(size_t)i]);
  } else {
    for (int i = o.a; i <= o.b; ++i) inner += tok_text(sc.toks[(size_t)i]);
  }
  QH p = QH::newDictionary();
  p.replaceKey("/K", QH::newName(o.kind == OK_IMAGE ? "/img" : o.kind == OK_INLINE ? "/inl" : o.kind == OK_FORM ? "/form" : "/vec"));
  p.replaceKey("/Id", QH::newInteger(new_id(s)));
  p.replaceKey("/L", marr(o.L));
  p.replaceKey("/P", marr(M{}));
  p.replaceKey("/C0", marr(st.ctm));
  p.replaceKey("/Cl", marr(st.ctm));
  p.replaceKey("/St", QH::newString(st.prefix(&o.raw)));
  QH in = s.q.newStream();
  in.replaceStreamData(inner, QH::newNull(), QH::newNull());
  p.replaceKey("/In", in);
  if (crop_from_clip) {
    QH c = QH::newArray();
    for (double v : cr) c.appendItem(QH::newReal(v, 5));
    p.replaceKey("/Cr", c);
    p.replaceKey("/Cr0", c);
  }
  if (!o.xname.empty()) p.replaceKey("/X", QH::newName(o.xname));
  p.replaceKey("/Np", QH::newInteger((long long)o.paints.size()));
  if (o.kind == OK_VECTOR || o.kind == OK_FORM) {
    p.replaceKey("/F0", QH::newString(o.fill));
    p.replaceKey("/S0", QH::newString(o.stroke));
    p.replaceKey("/W0", QH::newReal(o.lw, 3));
  }
  return p;
}

// caminho de uma forma no quadrado unitário mapeado por V (coordenadas da página)
std::string shape_path(const std::string& type, const M& V) {
  auto P = [&](double u, double v) {
    double x, y;
    V.apply(u, v, x, y);
    return num(x) + " " + num(y) + " ";
  };
  const double k = 0.5522847498;
  if (type == "/ellipse") {
    std::string s = P(1, 0.5) + "m ";
    s += P(1, 0.5 + 0.5 * k) + P(0.5 + 0.5 * k, 1) + P(0.5, 1) + "c ";
    s += P(0.5 - 0.5 * k, 1) + P(0, 0.5 + 0.5 * k) + P(0, 0.5) + "c ";
    s += P(0, 0.5 - 0.5 * k) + P(0.5 - 0.5 * k, 0) + P(0.5, 0) + "c ";
    s += P(0.5 + 0.5 * k, 0) + P(1, 0.5 - 0.5 * k) + P(1, 0.5) + "c h\n";
    return s;
  }
  if (type == "/rrect") {
    // raio de 15% do lado menor, nas unidades de cada eixo
    double w = std::hypot(V.a, V.b), h = std::hypot(V.c, V.d);
    double r = 0.15 * std::min(w, h);
    double ru = w > 0 ? r / w : 0, rv = h > 0 ? r / h : 0;
    std::string s = P(ru, 0) + "m " + P(1 - ru, 0) + "l ";
    s += P(1 - ru + ru * k, 0) + P(1, rv - rv * k) + P(1, rv) + "c " + P(1, 1 - rv) + "l ";
    s += P(1, 1 - rv + rv * k) + P(1 - ru + ru * k, 1) + P(1 - ru, 1) + "c " + P(ru, 1) + "l ";
    s += P(ru - ru * k, 1) + P(0, 1 - rv + rv * k) + P(0, 1 - rv) + "c " + P(0, rv) + "l ";
    s += P(0, rv - rv * k) + P(ru - ru * k, 0) + P(ru, 0) + "c h\n";
    return s;
  }
  if (type == "/triangle") return P(0.5, 1) + "m " + P(1, 0) + "l " + P(0, 0) + "l h\n";
  if (type == "/line" || type == "/arrow") return P(0, 0.5) + "m " + P(1, 0.5) + "l\n";
  return P(0, 0) + "m " + P(1, 0) + "l " + P(1, 1) + "l " + P(0, 1) + "l h\n";
}

std::string rgb_op(QH a, bool stroke) {
  double r, g, b;
  if (!arr_rgb(a, r, g, b)) return "";
  return num(r) + " " + num(g) + " " + num(b) + (stroke ? " RG\n" : " rg\n");
}

// Conteúdo interno com substituições (imagem trocada, cores/traço novos).
std::string inner_text(QH p, double lw_scale) {
  auto toks = stream_tokens(p.getKey("/In"));
  std::string X = p.getKey("/X").isName() ? p.getKey("/X").getName() : "";
  std::string Dst = p.getKey("/Dst").isName() ? p.getKey("/Dst").getName() : "";
  bool fi = p.getKey("/Fi").isArray(), sk = p.getKey("/Sk").isArray();
  bool nofill = p.getKey("/NoF").isBool() && p.getKey("/NoF").getBoolValue();
  bool nostroke = p.getKey("/NoS").isBool() && p.getKey("/NoS").getBoolValue();
  double lw = numv(p.getKey("/Lw"), -1);
  int dash = (int)numv(p.getKey("/Ds"), -1);
  std::string pre;
  if (fi) pre += rgb_op(p.getKey("/Fi"), false);
  if (sk) pre += rgb_op(p.getKey("/Sk"), true);
  double ulw = lw >= 0 && lw_scale > 0 ? lw / lw_scale : -1;
  if (ulw >= 0) pre += num(ulw) + " w\n";
  if (dash == 1) {
    double u = (ulw > 0 ? ulw : 1 / std::max(lw_scale, 1e-6));
    pre += "[" + num(3 * u) + " " + num(2 * u) + "] 0 d\n";
  } else if (dash == 0) {
    pre += "[] 0 d\n";
  }
  std::string out = pre;
  static const std::set<std::string> fill_ops = {"rg", "g", "k", "cs", "sc", "scn"};
  static const std::set<std::string> stroke_ops = {"RG", "G", "K", "CS", "SC", "SCN"};
  int npaint = 0;
  for (auto& t : toks)
    if (t.op == "f" || t.op == "F" || t.op == "f*" || t.op == "S" || t.op == "s" || t.op == "B" || t.op == "B*" || t.op == "b" || t.op == "b*") ++npaint;
  bool single = npaint == 1;
  bool in_text = false;
  bool sub_open = false, any_open = false;  // subcaminho aberto (linha) no caminho atual
  for (auto t : toks) {
    if (t.op == "BT") in_text = true;
    if (t.op == "ET") in_text = false;
    if (t.op == "m") any_open = any_open || sub_open, sub_open = false;
    if (t.op == "l" || t.op == "c" || t.op == "v" || t.op == "y") sub_open = true;
    if (t.op == "h") sub_open = false;
    // rótulos dentro do desenho mantêm a cor própria
    if ((fi || nofill) && fill_ops.count(t.op) && !in_text) continue;
    if ((sk || nostroke) && stroke_ops.count(t.op)) continue;
    if (ulw >= 0 && t.op == "w") continue;
    if (dash >= 0 && t.op == "d") continue;
    if (!X.empty() && !Dst.empty() && t.op == "Do" && t.args.size() == 1 && t.args[0].isName() && t.args[0].getName() == X)
      t.args[0] = QH::newName(Dst);
    if (nofill || nostroke) {
      // pinta só o que sobrou: f->n quando sem preenchimento, S->n sem traço, B->S ou f
      static const std::set<std::string> F = {"f", "F", "f*"}, S = {"S", "s"}, B = {"B", "B*", "b", "b*"};
      if (nofill && F.count(t.op)) t.op = "n";
      if (nostroke && S.count(t.op)) t.op = "n";
      if (B.count(t.op)) {
        bool closep = t.op == "b" || t.op == "b*";
        bool eo = t.op == "B*" || t.op == "b*";
        if (nofill && nostroke) t.op = "n";
        else if (nofill) t.op = closep ? "s" : "S";
        else if (nostroke) t.op = eo ? "f*" : "f";
      }
    }
    // cor de contorno pedida numa forma só preenchida: passa a ter contorno (como no Word)
    static const std::set<std::string> paint_all = {"f", "F", "f*", "S", "s", "B", "B*", "b", "b*", "n"};
    if (single && paint_all.count(t.op)) {
      bool open_path = any_open || sub_open;
      if (sk && !nostroke && (t.op == "f" || t.op == "F")) t.op = "B";
      else if (sk && !nostroke && t.op == "f*") t.op = "B*";
      if (fi && !nofill && (t.op == "s" || (t.op == "S" && !open_path))) t.op = "B";
      any_open = sub_open = false;
    }
    out += tok_text(t);
  }
  return out;
}

// caixa de texto: sistema local (pontos, origem no canto superior esquerdo, y para cima) -> página
M tbox_local(const M& V) {
  double w = std::hypot(V.a, V.b), h = std::hypot(V.c, V.d);
  if (w < 1e-9 || h < 1e-9) return M{};
  double tx, ty;
  V.apply(0, 1, tx, ty);
  return M{V.a / w, V.b / w, V.c / h, V.d / h, tx, ty};
}

// Conteúdo atual do texto de uma caixa (o editor de texto o reescreve na página).
void sync_inner(Session& s, const Scan& sc, const Obj& o, QH p) {
  if (!o.ours || o.kind != OK_TBOX) return;
  for (int i = o.a; i <= o.b; ++i) {
    auto& t = sc.toks[(size_t)i];
    if (t.op != "BMC" || t.args.size() != 1 || !t.args[0].isName() || t.args[0].getName() != "/FlTx") continue;
    int e = sc.mmatch[(size_t)i];
    if (e <= i) return;
    std::string in;
    for (int j = i + 1; j < e; ++j) in += tok_text(sc.toks[(size_t)j]);
    QH st = s.q.newStream();
    st.replaceStreamData(in, QH::newNull(), QH::newNull());
    p.replaceKey("/In", st);
    return;
  }
}

std::string gen_block(Session& s, QH pg, QH p, const std::string& pname) {
  QH res = ensure_res(s, pg);
  M L = arrm(p.getKey("/L")), P = arrm(p.getKey("/P")), C0 = arrm(p.getKey("/C0")), Cl = arrm(p.getKey("/Cl"));
  M crop = crop_map(p);
  M V = crop * L * P;  // moldura visível
  M Vfull = L * P;
  std::string kind = p.getKey("/K").isName() ? p.getKey("/K").getName() : "/vec";
  std::string b = "/FiLumeObj " + pname + " BDC\nq\n";
  if (!Cl.identity()) b += mstr(minv(Cl)) + " cm\n";
  QH st = p.getKey("/St");
  if (st.isString()) b += st.getStringValue();
  double alpha = numv(p.getKey("/A"), 1);
  if (alpha < 0.999) {
    std::string gn;
    ext_gstate(s, res, {{"/ca", QH::newReal(alpha, 3)}, {"/CA", QH::newReal(alpha, 3)}}, gn);
    b += gn + " gs\n";
  }
  b += "q\n";
  QH cr = p.getKey("/Cr");
  bool cropped = cr.isArray();
  if (cropped && kind != "/shape") b += poly(V) + "W n\n";
  if (kind == "/tbox") {
    // caixa de texto: fundo e borda na moldura; o texto, no sistema local da
    // caixa (origem no canto superior esquerdo, em pontos), dentro de /FlTx
    double lw = numv(p.getKey("/Lw"), 0.75);
    bool f = p.getKey("/Fi").isArray();
    bool k = p.getKey("/Sk").isArray() && lw > 0;
    std::string d;
    if (f) d += rgb_op(p.getKey("/Fi"), false);
    if (k) d += rgb_op(p.getKey("/Sk"), true) + num(lw) + " w 0 J 0 j\n";
    if (k && numv(p.getKey("/Ds"), 0) == 1) d += "[" + num(3 * lw) + " " + num(2 * lw) + "] 0 d\n";
    if (f || k) d += shape_path("/rect", Vfull) + (f && k ? "B\n" : f ? "f\n" : "S\n");
    b += d + "Q\nq\n" + mstr(tbox_local(Vfull)) + " cm\n/FlTx BMC\n";
    QH in = p.getKey("/In");
    if (in.isStream()) {
      auto buf = in.getStreamData(qpdf_dl_generalized);
      b.append((const char*)buf->getBuffer(), buf->getSize());
    }
    b += "\nEMC\n";
  } else if (kind == "/shape") {
    std::string type = p.getKey("/Sh").isName() ? p.getKey("/Sh").getName() : "/rect";
    double lw = numv(p.getKey("/Lw"), 1);
    bool f = p.getKey("/Fi").isArray() && type != "/line" && type != "/arrow";
    bool k = p.getKey("/Sk").isArray() && lw > 0;
    std::string d;
    if (f) d += rgb_op(p.getKey("/Fi"), false);
    if (k) d += rgb_op(p.getKey("/Sk"), true) + num(lw) + " w 1 J 1 j\n";
    if (k && numv(p.getKey("/Ds"), 0) == 1) d += "[" + num(3 * lw) + " " + num(2 * lw) + "] 0 d\n";
    if (f || k) d += shape_path(type, Vfull) + (f && k ? "B\n" : f ? "f\n" : "S\n");
    if (type == "/arrow" && k) {
      // ponta: triângulo cheio na extremidade (u=1)
      double x1, y1, x0, y0;
      Vfull.apply(1, 0.5, x1, y1);
      Vfull.apply(0, 0.5, x0, y0);
      double len = std::hypot(x1 - x0, y1 - y0);
      if (len > 1e-6) {
        double ux = (x1 - x0) / len, uy = (y1 - y0) / len, hl = std::min(len * 0.4, 4 + 3 * lw), hw = hl * 0.6;
        double bx = x1 - ux * hl, by = y1 - uy * hl;
        d += rgb_op(p.getKey("/Sk"), false) + num(x1) + " " + num(y1) + " m " + num(bx - uy * hw) + " " + num(by + ux * hw) + " l " +
             num(bx + uy * hw) + " " + num(by - ux * hw) + " l h f\n";
      }
    }
    b += d;
  } else {
    std::string mode = p.getKey("/Md").isName() ? p.getKey("/Md").getName() : "";
    double sc = std::sqrt(std::fabs((C0 * P).a * (C0 * P).d - (C0 * P).b * (C0 * P).c));
    std::string in = inner_text(p, sc);
    std::string body = "q\n" + mstr(C0 * P) + " cm\n" + in + "Q\n";
    if ((mode == "/gray" || mode == "/sepia" || mode == "/bw") && (kind == "/img" || kind == "/inl")) {
      // grupo isolado: a imagem e, por cima, um retângulo que tira a cor
      // (/Saturation com cinza) ou tinge (/Color com sépia) sem tocar nos pixels
      QH fres = res.shallowCopy();
      QH eg = fres.getKey("/ExtGState").isDictionary() ? fres.getKey("/ExtGState").shallowCopy() : QH::newDictionary();
      QH g = QH::newDictionary();
      g.replaceKey("/BM", QH::newName(mode == "/sepia" ? "/Color" : "/Saturation"));
      eg.replaceKey("/FlBlend", s.q.makeIndirectObject(g));
      fres.replaceKey("/ExtGState", eg);
      std::string tint = mode == "/sepia" ? "0.44 0.26 0.08 rg\n" : "0.5 g\n";
      std::string fc = body + "q\n/FlBlend gs\n" + tint + poly(Vfull) + "f\nQ\n";
      QH fx = s.q.newStream();
      fx.replaceStreamData(fc, QH::newNull(), QH::newNull());
      QH fd = fx.getDict();
      fd.replaceKey("/Type", QH::newName("/XObject"));
      fd.replaceKey("/Subtype", QH::newName("/Form"));
      R bb = box_of(Vfull);
      QH bba = QH::newArray();
      for (double v : {bb.x0 - 1, bb.y0 - 1, bb.x1 + 1, bb.y1 + 1}) bba.appendItem(QH::newReal(v, 3));
      fd.replaceKey("/BBox", bba);
      fd.replaceKey("/Resources", fres);
      fd.replaceKey("/Group", QH::parse("<< /S /Transparency /I true /CS /DeviceRGB >>"));
      QH xo = ensure_sub(res, "/XObject");
      std::string fn = fresh_name(xo, "FlFm", s.counter);
      xo.replaceKey(fn, fx);
      b += fn + " Do\n";
    } else {
      b += body;
    }
  }
  b += "Q\n";
  double bw = numv(p.getKey("/Bw"), 0);
  if (bw > 0 && kind != "/shape") b += rgb_op(p.getKey("/Bc"), true) + num(bw) + " w [] 0 d 0 j\n" + poly(V) + "S\n";
  b += "Q\nEMC\n";
  return b;
}

// Estado que o conteúdo da faixa deixa para o que vem depois (sem pintar nada).
std::string replay_text(const Scan& sc, int a, int b) {
  // q..Q completo: nada vaza para depois
  if (a >= 0 && sc.toks[(size_t)a].op == "q" && sc.qmatch[(size_t)a] == b) return "";
  std::string r, path;
  bool clip = false;
  for (int i = a; i <= b; ++i) {
    const Tok& t = sc.toks[(size_t)i];
    if (path_ops().count(t.op)) {
      path += tok_text(t);
      continue;
    }
    if (t.op == "W" || t.op == "W*") {
      path += t.op + "\n";
      clip = true;
      continue;
    }
    if (paint_ops().count(t.op)) {
      if (clip) r += path + "n\n";
      path.clear();
      clip = false;
      continue;
    }
    path.clear();
    clip = false;
    if (t.op == "Do" || t.op == "BI" || t.op == "ID" || t.op == "EI" || t.op == "sh" || t.op == "BDC" || t.op == "BMC" ||
        t.op == "EMC" || t.op == "MP" || t.op == "DP")
      continue;
    // texto desenhado vai no bloco; só o estado (espaçamentos do ") continua valendo
    if (t.op == "\"" && t.args.size() == 3) {
      r += t.args[0].unparse() + " Tw " + t.args[1].unparse() + " Tc\n";
      continue;
    }
    if (is_text_show(t.op)) continue;
    r += tok_text(t);
  }
  return r;
}

// conteúdo sem a faixa [a,b] (trocada por `mid`), com o bloco no início ou no fim
std::string rebuild(const Scan& sc, int a, int b, const std::string& mid, const std::string& front, const std::string& back) {
  std::string out;
  for (int i = 0; i < (int)sc.toks.size(); ++i) {
    if (i == a) {
      out += mid;
      i = b;
      continue;
    }
    out += tok_text(sc.toks[(size_t)i]);
  }
  if (!front.empty()) {
    bool clean = sc.end_state.clips.empty() && sc.end_state.gs.empty() && sc.end_state.ctm.identity() &&
                 sc.qdepth.back() == 0;
    if (!clean) out = "q\n" + out + "\nQ\n";
    out += front;
  }
  if (!back.empty()) out = back + out;
  return out;
}

void set_content(Session& s, QH pg, const std::string& content) {
  QH ns = s.q.newStream();
  ns.replaceStreamData(content, QH::newNull(), QH::newNull());
  pg.replaceKey("/Contents", ns);
}

QH clone_props(QH p) { return p.shallowCopy(); }

QH store_props(Session& s, QH pg, QH p, std::string& name) {
  QH res = ensure_res(s, pg);
  QH pr = ensure_sub(res, "/Properties");
  name = fresh_name(pr, "FlOb", s.counter);
  QH ind = s.q.makeIndirectObject(p);
  pr.replaceKey(name, ind);
  return ind;
}

// procura o objeto com /Id
int find_by_id(Session& s, int page, long long id) {
  auto sc = scan_objects(s, page);
  for (size_t i = 0; i < sc->objs.size(); ++i)
    if (sc->objs[i].ours && (long long)numv(sc->objs[i].props.getKey("/Id"), -1) == id) return (int)i;
  return -1;
}

long long obj_id(QH p) { return (long long)numv(p.getKey("/Id"), -1); }

// Aplica a especificação a um dicionário (cópia) de objeto.
void apply_spec(Session& s, QH pg, const Disp& d, QH p, const ObjSpec& sp) {
  QH res = ensure_res(s, pg);
  std::string kind = p.getKey("/K").isName() ? p.getKey("/K").getName() : "/vec";
  if (sp.reset) {
    p.replaceKey("/P", marr(M{}));
    if (p.getKey("/Cr0").isArray())
      p.replaceKey("/Cr", p.getKey("/Cr0"));
    else if (p.hasKey("/Cr"))
      p.removeKey("/Cr");
    for (const char* k : {"/A", "/Md", "/Br", "/Ct", "/Dst", "/Bw", "/Bc", "/Fi", "/Sk", "/Lw", "/Ds", "/NoF", "/NoS"})
      if (p.hasKey(k) && kind != "/shape") p.removeKey(k);
    if (p.getKey("/X0").isName()) p.replaceKey("/X", p.getKey("/X0")), p.removeKey("/X0");
  }
  if (!sp.replace.empty()) {
    if (kind != "/img") throw std::runtime_error("Só imagens podem ser trocadas.");
    int w = 0, h = 0;
    QH im = image_from_file(s, sp.replace, w, h);
    QH xo = ensure_sub(res, "/XObject");
    std::string n = fresh_name(xo, "FlIm", s.counter);
    xo.replaceKey(n, im);
    if (!p.getKey("/X0").isName() && p.getKey("/X").isName()) p.replaceKey("/X0", p.getKey("/X"));
    // a imagem nova entra na moldura atual, mantendo a proporção dela
    M V = crop_map(p) * arrm(p.getKey("/L")) * arrm(p.getKey("/P"));
    Frame f = frame_of(V, d);
    double ar = (double)w / std::max(1, h);
    if (f.w / std::max(f.h, 1e-6) > ar)
      f.w = f.h * ar;
    else
      f.h = f.w / ar;
    // o conteúdo original desenha /X no quadrado unitário de L: troca o nome
    p.replaceKey("/Dst", QH::newName(n));
    p.replaceKey("/Src", QH::newName(n));
    if (p.hasKey("/Cr")) p.removeKey("/Cr");
    for (const char* k : {"/Br", "/Ct"})
      if (p.hasKey(k)) p.removeKey(k);
    M Lc = arrm(p.getKey("/L"));
    p.replaceKey("/P", marr(minv(Lc) * frame_matrix(f, d)));
  }
  if (sp.has_crop) {
    bool full = sp.crop[0] <= 1e-4 && sp.crop[1] <= 1e-4 && sp.crop[2] >= 1 - 1e-4 && sp.crop[3] >= 1 - 1e-4;
    if (sp.crop[2] - sp.crop[0] < 1e-3 || sp.crop[3] - sp.crop[1] < 1e-3) throw std::runtime_error("Recorte vazio.");
    if (full) {
      if (p.hasKey("/Cr")) p.removeKey("/Cr");
    } else {
      QH c = QH::newArray();
      for (double v : sp.crop) c.appendItem(QH::newReal(v, 5));
      p.replaceKey("/Cr", c);
    }
  }
  if (sp.has_frame) {
    if (sp.frame.w < 0.5 && kind != "/shape") throw std::runtime_error("Tamanho muito pequeno.");
    M crop = crop_map(p);
    M target = frame_matrix(sp.frame, d);  // quadrado unitário -> página (moldura visível)
    M L = arrm(p.getKey("/L"));
    if (kind == "/tbox") {
      // sem espelhar; a altura pedida vira mínima (a caixa cresce com o texto)
      Frame fr = sp.frame;
      fr.flip = false;
      // altura mudada de propósito vira mínima; senão a caixa acompanha o texto
      M L0 = arrm(p.getKey("/L"));
      if (std::fabs(fr.h - std::hypot(L0.c, L0.d)) > 0.3) p.replaceKey("/Mh", QH::newReal(fr.h, 3));
      p.replaceKey("/L", marr(frame_matrix(fr, d)));
      p.replaceKey("/P", marr(M{}));
    } else if (kind == "/shape") {
      p.replaceKey("/L", marr(target));
      p.replaceKey("/P", marr(M{}));
    } else {
      // crop * L * P = target  =>  P = inv(crop*L) * target
      M CL = crop * L;
      M inv;
      if (!CL.invert(inv)) throw std::runtime_error("Objeto degenerado.");
      p.replaceKey("/P", marr(inv * target));
    }
  }
  if (sp.alpha >= 0) {
    if (sp.alpha >= 0.999)
      p.removeKey("/A");
    else
      p.replaceKey("/A", QH::newReal(sp.alpha, 3));
  }
  if (!sp.mode.empty()) {
    if (kind != "/img" && kind != "/inl") throw std::runtime_error("Cores de imagem só valem para imagens.");
    std::string m = sp.mode == "cinza" ? "/gray" : sp.mode == "sepia" ? "/sepia" : sp.mode == "pb" ? "/bw" : "";
    if (m.empty())
      p.removeKey("/Md");
    else
      p.replaceKey("/Md", QH::newName(m));
  }
  bool bwmode = p.getKey("/Md").isName() && p.getKey("/Md").getName() == "/bw";
  double br = sp.has_adj ? sp.bright : numv(p.getKey("/Br"), 0);
  double ct = sp.has_adj ? sp.contrast : numv(p.getKey("/Ct"), 0);
  if (sp.has_adj || !sp.mode.empty() || !sp.replace.empty()) {
    if (sp.has_adj) {
      if (std::fabs(br) < 1e-3) p.removeKey("/Br"); else p.replaceKey("/Br", QH::newReal(br, 3));
      if (std::fabs(ct) < 1e-3) p.removeKey("/Ct"); else p.replaceKey("/Ct", QH::newReal(ct, 3));
    }
    double ect = bwmode ? 1.0 : ct;  // preto e branco: contraste máximo
    if (kind == "/img") {
      std::string src = p.getKey("/Src").isName() ? p.getKey("/Src").getName() : p.getKey("/X").isName() ? p.getKey("/X").getName() : "";
      if (std::fabs(br) < 1e-3 && std::fabs(ect) < 1e-3) {
        if (p.getKey("/Src").isName())
          p.replaceKey("/Dst", p.getKey("/Src"));
        else if (p.hasKey("/Dst"))
          p.removeKey("/Dst");
      } else {
        QH srcx = res_entry(res, "/XObject", src);
        QH ni = adjusted_image(s, srcx, br, bwmode ? 1.0 : ect);
        QH xo = ensure_sub(res, "/XObject");
        std::string n = fresh_name(xo, "FlIm", s.counter);
        xo.replaceKey(n, ni);
        p.replaceKey("/Dst", QH::newName(n));
      }
    } else if (sp.has_adj && (std::fabs(br) > 1e-3 || std::fabs(ct) > 1e-3)) {
      throw std::runtime_error("Brilho e contraste valem só para imagens em XObject.");
    }
  }
  if (sp.bw >= 0) {
    if (sp.bw <= 0) {
      p.removeKey("/Bw");
      p.removeKey("/Bc");
    } else {
      double r, g, b;
      if (!parse_hex6(sp.bcolor, r, g, b)) r = g = b = 0;
      p.replaceKey("/Bw", QH::newReal(sp.bw, 3));
      p.replaceKey("/Bc", rgb_arr(r, g, b));
    }
  }
  auto color = [&](const std::string& v, const char* key, const char* nokey) {
    if (v.empty()) return;
    double r, g, b;
    if (v == "=") {
      p.removeKey(key);
      p.removeKey(nokey);
    } else if (v == "-") {
      p.removeKey(key);
      p.replaceKey(nokey, QH::newBool(true));
    } else if (parse_hex6(v, r, g, b)) {
      p.replaceKey(key, rgb_arr(r, g, b));
      p.removeKey(nokey);
    }
  };
  if (kind == "/img" || kind == "/inl") {
    if (!sp.fill.empty() || !sp.stroke.empty()) throw std::runtime_error("Imagens não têm cor de preenchimento.");
  } else {
    color(sp.fill, "/Fi", "/NoF");
    color(sp.stroke, "/Sk", "/NoS");
  }
  if (sp.lw >= 0) p.replaceKey("/Lw", QH::newReal(sp.lw, 3));
  if (sp.dash >= 0) p.replaceKey("/Ds", QH::newInteger(sp.dash));
  if (!sp.wrap.empty()) {
    static const std::map<std::string, std::string> W = {
        {"frente", "/front"}, {"atras", "/behind"}, {"quadrado", "/square"}, {"justo", "/tight"}, {"acima_abaixo", "/topbottom"}};
    auto it = W.find(sp.wrap);
    if (it == W.end()) throw std::runtime_error("Disposição do texto desconhecida.");
    p.replaceKey("/Wr", QH::newName(it->second));
  }
  if (sp.wdist >= 0) p.replaceKey("/Wd", QH::newReal(sp.wdist, 2));
}

// Disposição do texto guardada no objeto (nome em português) ou "-".
std::string wrap_name(const Obj& o) {
  if (!o.ours || !o.props.getKey("/Wr").isName()) return "-";
  std::string m = o.props.getKey("/Wr").getName();
  return m == "/behind" ? "atras" : m == "/square" ? "quadrado" : m == "/tight" ? "justo" : m == "/topbottom" ? "acima_abaixo" : "frente";
}

int wrap_mode(const Obj& o) {
  std::string n = wrap_name(o);
  return n == "quadrado" ? 1 : n == "justo" ? 2 : n == "acima_abaixo" ? 3 : 0;
}

// Contorno do objeto (para "comprimido"): forma inserida ou a moldura (girada).
std::vector<std::pair<double, double>> obj_outline(const Obj& o) {
  M V = visual_of(o);
  std::vector<std::pair<double, double>> pts;
  auto P = [&](double u, double v) {
    double x, y;
    V.apply(u, v, x, y);
    pts.push_back({x, y});
  };
  std::string sh = o.ours && o.props.getKey("/Sh").isName() ? o.props.getKey("/Sh").getName() : "";
  if (o.kind == OK_SHAPE && sh == "/ellipse") {
    for (int k = 0; k < 36; ++k) P(0.5 + 0.5 * std::cos(k * 3.14159265358979 / 18), 0.5 + 0.5 * std::sin(k * 3.14159265358979 / 18));
  } else if (o.kind == OK_SHAPE && sh == "/triangle") {
    P(0.5, 1), P(1, 0), P(0, 0);
  } else {
    for (auto& c : corners(V)) pts.push_back({c.x, c.y});
  }
  return pts;
}

// Disposição que o PDF sugere para um objeto ainda sem disposição própria.
std::string infer_wrap(Session& s, int page, const Scan& sc, const Obj& o) {
  const R& ob = o.vbox;
  double pa = (sc.crop.x1 - sc.crop.x0) * (sc.crop.y1 - sc.crop.y0);
  if ((ob.x1 - ob.x0) * (ob.y1 - ob.y0) > 0.85 * pa) return "atras";
  auto a = analyze(s, page);
  bool over = false, side = false, stack = false;
  int first_text_op = -1;
  for (auto& L : a->lines) {
    if (L.frame >= 0 || L.g.empty()) continue;
    double ly0 = L.y + L.desc, ly1 = L.y + L.asc;
    bool vo = std::min(ly1, ob.y1) - std::max(ly0, ob.y0) > 0.3 * (ly1 - ly0);
    bool ho = std::min(L.x1, ob.x1) - std::max(L.x0, ob.x0) > 0;
    if (vo && ho) {
      over = true;
      int op = a->glyphs[(size_t)L.g.front()].op;
      if (first_text_op < 0 || op < first_text_op) first_text_op = op;
    } else if (vo && (L.x1 <= ob.x0 + 1 || L.x0 >= ob.x1 - 1) && std::min(std::fabs(L.x1 - ob.x0), std::fabs(L.x0 - ob.x1)) < 48) {
      side = true;
    } else if (ho && !vo && (std::fabs(ly0 - ob.y1) < 4 * L.size || std::fabs(ob.y0 - ly1) < 4 * L.size)) {
      stack = true;
    }
  }
  if (over) return o.a < first_text_op ? "atras" : "frente";
  if (side) return "quadrado";
  if (stack) return "acima_abaixo";
  return "frente";
}

// objetos com disposição do texto na página (o motor de texto desvia deles)
void wrap_obstacles(Session& s, int page, std::vector<WrapObs>& out) {
  auto sc = scan_objects(s, page);
  for (auto& o : sc->objs) {
    int mode = wrap_mode(o);
    if (!mode) continue;
    WrapObs w;
    w.id = obj_id(o.props);
    w.mode = mode;
    w.dist = numv(o.props.getKey("/Wd"), 9);
    w.poly = obj_outline(o);
    for (auto& [x, y] : w.poly) w.box.add(x, y);
    out.push_back(w);
  }
}


// Grava o objeto `o` (já com dicionário novo `p`) e devolve o índice novo.
int commit_obj(Session& s, int page, Scan& sc, const Obj& o, QH p, const std::string& z, bool del) {
  QH pg = s.pages[(size_t)page];
  std::string name;
  std::string replay = o.ours ? "" : replay_text(sc, o.a, o.b);
  std::string content;
  if (del) {
    content = rebuild(sc, o.a, o.b, replay, "", "");
  } else {
    if (!z.empty()) p.replaceKey("/Cl", marr(M{}));  // vai para o começo/fim: CTM inicial
    store_props(s, pg, p, name);
    std::string blk = gen_block(s, pg, p, name);
    if (z == "frente")
      content = rebuild(sc, o.a, o.b, replay, blk, "");
    else if (z == "tras")
      content = rebuild(sc, o.a, o.b, replay, "", blk);
    else
      content = rebuild(sc, o.a, o.b, blk + replay, "", "");
  }
  set_content(s, pg, content);
  s.cache.erase(page);
  if (del) return -1;
  return find_by_id(s, page, obj_id(p));
}

}  // namespace
}  // namespace fl::edit
extern "C" char* fl_edit_apply(FlEdit* e, int32_t page, int32_t block, const char* spec_text, int32_t commit, uint8_t** pdf, size_t* pdf_len);
namespace fl::edit {
namespace {
// Refaz um parágrafo por dentro (sem entrada própria no desfazer); guarda as áreas mudadas.
void inner_apply(FlEdit* e, int page, int block, const std::string& spec, const char* fail) {
  char* out = fl_edit_apply(e, page, block, spec.c_str(), 1, nullptr, nullptr);
  if (!out) {
    std::string why = fl_last_error() ? fl_last_error() : "";
    throw std::runtime_error(std::string(fail) + (why.empty() ? "" : " (" + why + ")"));
  }
  std::istringstream is(out);
  std::string line;
  while (std::getline(is, line))
    if (line.rfind("D\t", 0) == 0) e->s.pending_dirty[page] += line + "\n";
  fl_free(out);
}

// Letras da página (sem espaços, em ordem), para conferir que refazer as linhas não perdeu nada.
std::u32string page_chars(Session& s, int page) {
  auto a = analyze(s, page);
  std::u32string t;
  for (auto& b : a->blocks)
    for (auto& r : block_runs(*a, b))
      for (char32_t c : r.text)
        if (!is_space(c) && c != U'\n' && c != 0xAD) t += c;
  std::sort(t.begin(), t.end());
  return t;
}

// Texto da caixa (sem espaços), para conferir que refazer as linhas não perdeu nada.
std::u32string tbox_text(Session& s, int page, long long id) {
  auto a = analyze(s, page);
  std::u32string t;
  for (auto& b : a->blocks)
    if (b.tbox == id)
      for (auto& r : block_runs(*a, b))
        for (char32_t c : r.text)
          if (!is_space(c) && c != U'\n') t += c;
  return t;
}

// Altura do texto de uma caixa (do topo ao pé do último parágrafo + margem), ou -1.
double tbox_text_h(Session& s, int page, long long id) {
  auto a = analyze(s, page);
  double ymin = 1e18;
  double pad = 0;
  for (auto& b : a->blocks) {
    if (b.tbox != id || b.mark < 0) continue;
    const auto& cm = b.frame >= 0 ? a->fctx[(size_t)b.frame] : a->ctx;
    auto it = cm.find(b.anchor);
    M inv;
    if (it == cm.end() || !it->second.ctm.invert(inv)) continue;
    R lb = transform(b.box, inv);
    ymin = std::min(ymin, lb.y0);
    pad = a->marks.at(b.mark).tbpad;
  }
  return ymin > 1e17 ? -1 : -ymin + pad / 2;
}

// Ajusta a altura da caixa ao texto (o topo fica parado). Devolve a área alterada (página).
R tbox_fit(Session& s, int page, long long id, double th) {
  int idx = find_by_id(s, page, id);
  if (idx < 0) return R{};
  auto sc = scan_objects(s, page);
  const Obj& o = sc->objs[(size_t)idx];
  if (o.kind != OK_TBOX) return R{};
  QH p = clone_props(o.props);
  M L = arrm(p.getKey("/L"));
  double h = std::hypot(L.c, L.d);
  double nh = std::max({th, numv(p.getKey("/Mh"), 0), 6.0});
  if (h < 1e-6 || std::fabs(nh - h) < 0.05) return R{};
  double ux = L.c / h, uy = L.d / h, tx, ty;
  L.apply(0, 1, tx, ty);
  M nL{L.a, L.b, ux * nh, uy * nh, tx - ux * nh, ty - uy * nh};
  p.replaceKey("/L", marr(nL));
  sync_inner(s, *sc, o, p);
  R area = box_of(L);
  R nb = box_of(nL);
  area.add(nb.x0, nb.y0), area.add(nb.x1, nb.y1);
  commit_obj(s, page, *sc, o, p, "", false);
  return area;
}

std::string obj_line(const Scan& sc, size_t i, const std::string& inferred) {
  const Obj& o = sc.objs[i];
  M V = visual_of(o);
  Frame f = frame_of(V, sc.disp);
  auto c = corners(V);
  std::string q;
  for (auto& pt : c) {
    double u, v;
    sc.disp.map(pt.x, pt.y, u, v);
    char b[48];
    std::snprintf(b, sizeof b, "\t%.5f\t%.5f", u, v);
    q += b;
  }
  QH p = o.props;
  auto pnum = [&](const char* k, double def) { return o.ours ? numv(p.getKey(k), def) : def; };
  double cr[4] = {0, 0, 1, 1};
  if (o.ours && p.getKey("/Cr").isArray() && p.getKey("/Cr").getArrayNItems() == 4)
    for (int k = 0; k < 4; ++k) cr[k] = numv(p.getKey("/Cr").getArrayItem(k));
  if (!o.ours && o.has_cr0)
    for (int k = 0; k < 4; ++k) cr[k] = o.cr0[k];
  std::string mode = o.ours && p.getKey("/Md").isName() ? p.getKey("/Md").getName().substr(1) : "normal";
  if (mode == "gray") mode = "cinza";
  if (mode == "bw") mode = "pb";
  std::string bc = "-";
  double r, g, b;
  if (o.ours && arr_rgb(p.getKey("/Bc"), r, g, b)) bc = hex6(r, g, b);
  std::string shape = o.ours && p.getKey("/Sh").isName() ? p.getKey("/Sh").getName().substr(1) : "-";
  bool nof = o.ours && p.getKey("/NoF").isBool(), nos = o.ours && p.getKey("/NoS").isBool();
  int dash = (int)pnum("/Ds", 0);
  long long np = o.ours ? (p.getKey("/Np").isInteger() ? p.getKey("/Np").getIntValue() : 1) : (long long)o.paints.size();
  char buf[1024];
  std::snprintf(buf, sizeof buf, "O\t%zu\t%s\t%s%s\t%.3f\t%.3f\t%.3f\t%.3f\t%.3f\t%d\t%.3f\t%.5f\t%.5f\t%.5f\t%.5f\t%s\t%.3f\t%.3f\t%.3f\t%s\t%s\t%s\t%.3f\t%d\t%s\t%d\t%d\t%d\t%s",
                i, kKindName[o.kind], sc.disp.rect(o.vbox).c_str(), q.c_str(), f.cx, f.cy, f.w, f.h, f.rot, f.flip ? 1 : 0,
                pnum("/A", 1), cr[0], cr[1], cr[2], cr[3], mode.c_str(), pnum("/Br", 0), pnum("/Ct", 0), pnum("/Bw", 0), bc.c_str(),
                nof ? "-" : o.fill.c_str(), nos ? "-" : o.stroke.c_str(), o.ours && p.hasKey("/Lw") ? numv(p.getKey("/Lw")) : o.lw, dash,
                shape.c_str(), o.pxw, o.pxh, o.ours ? 1 : 0, o.reason.empty() ? "-" : o.reason.c_str());
  char wb[64];
  std::snprintf(wb, sizeof wb, "\t%.2f", o.ours ? numv(p.getKey("/Wd"), 9) : 9.0);
  return std::string(buf) + "\t" + std::to_string(np) + "\t" + wrap_name(o) + wb + "\t" + inferred + "\n";
}

// moldura padrão de um objeto novo: centro (tela) e tamanho em pontos
Frame new_frame(const Disp& d, double cx, double cy, double w, double h) {
  Frame f;
  f.cx = cx > 0 ? cx : d.W() / 2;
  f.cy = cy > 0 ? cy : d.H() / 2;
  f.w = w, f.h = h;
  return f;
}

int insert_props(Session& s, int page, QH p) {
  QH pg = s.pages[(size_t)page];
  auto sc = scan_objects(s, page);
  std::string name;
  store_props(s, pg, p, name);
  std::string blk = gen_block(s, pg, p, name);
  set_content(s, pg, rebuild(*sc, -1, -1, "", blk, ""));
  s.cache.erase(page);
  return find_by_id(s, page, obj_id(p));
}

// recursos citados pelo conteúdo (para copiar o objeto para outra página)
void collect_names(const std::vector<Tok>& toks, std::set<std::pair<std::string, std::string>>& out) {
  for (auto& t : toks) {
    auto nm = [&](size_t i, const char* cat) {
      if (i < t.args.size() && t.args[i].isName()) out.insert({cat, t.args[i].getName()});
    };
    if (t.op == "Do") nm(0, "/XObject");
    else if (t.op == "gs") nm(0, "/ExtGState");
    else if (t.op == "cs" || t.op == "CS") nm(0, "/ColorSpace");
    else if (t.op == "sh") nm(0, "/Shading");
    else if (t.op == "Tf") nm(0, "/Font");
    else if ((t.op == "scn" || t.op == "SCN") && !t.args.empty()) nm(t.args.size() - 1, "/Pattern");
    else if ((t.op == "BDC" || t.op == "DP") && t.args.size() == 2) nm(1, "/Properties");
  }
}

}  // namespace
}  // namespace fl::edit

// ------------------------------------------------------------------ API C (objetos)
extern "C" {

char* fl_edit_objects(FlEdit* e, int32_t page) {
  if (!check_page(e, page)) return nullptr;
  try {
    auto sc = scan_objects(e->s, page);
    std::string out;
    for (size_t i = 0; i < sc->objs.size(); ++i)
      out += obj_line(*sc, i, wrap_name(sc->objs[i]) == "-" ? infer_wrap(e->s, page, *sc, sc->objs[i]) : "-");
    return fl::dup_cstr(out);
  } catch (std::exception& ex) {
    fl::set_error(std::string("Falha ao ler os objetos da página: ") + ex.what());
    return nullptr;
  }
}

char* fl_edit_take_dirty(FlEdit* e, int32_t page) {
  if (!check_page(e, page)) return nullptr;
  std::string out;
  auto it = e->s.pending_dirty.find(page);
  if (it != e->s.pending_dirty.end()) out = it->second, e->s.pending_dirty.erase(it);
  return fl::dup_cstr(out);
}

int32_t fl_edit_object(FlEdit* e, int32_t page, int32_t id, const char* spec) {
  if (!check_page(e, page) || !spec) return -2;
  Session& s = e->s;
  QH pg = s.pages[(size_t)page];
  Snap before = capture(pg, page, res_objs(pg));
  try {
    auto sc = scan_objects(s, page);
    if (id < 0 || id >= (int32_t)sc->objs.size()) throw std::runtime_error("Objeto inválido.");
    const Obj& o = sc->objs[(size_t)id];
    ObjSpec sp = parse_obj_spec(spec);
    if (!o.reason.empty() && (sp.has_adj || !sp.mode.empty())) throw std::runtime_error("Este objeto não aceita ajustes de cor.");
    QH res = ensure_res(s, pg);
    QH p = o.ours ? clone_props(o.props) : wrap_props(s, *sc, o, res);
    if (!o.ours && o.kind == OK_FORM && !sp.mode.empty()) throw std::runtime_error("Cores de imagem só valem para imagens.");
    if (!sp.del) apply_spec(s, pg, sc->disp, p, sp);
    bool tb = o.kind == OK_TBOX && !sp.del;
    double oldw = tb ? std::hypot(arrm(o.props.getKey("/L")).a, arrm(o.props.getKey("/L")).b) : 0;
    if (tb) sync_inner(s, *sc, o, p);
    // atrás/na frente do texto: vai para o começo/fim do conteúdo da página
    std::string z = sp.z;
    if (z.empty() && sp.wrap == "atras") z = "tras";
    if (z.empty() && sp.wrap == "frente") z = "frente";
    int r = commit_obj(s, page, *sc, o, p, z, sp.del);
    if (tb) {
      // largura nova: refaz o texto da caixa (quebra de linha) e ajusta a altura
      long long id = obj_id(p);
      size_t n0 = s.undo.size();
      M nL = arrm(p.getKey("/L"));
      if (std::fabs(std::hypot(nL.a, nL.b) - oldw) > 0.05) {
        std::u32string before_txt = tbox_text(s, page, id);
        size_t nb = 0;
        for (auto& b : analyze(s, page)->blocks) nb += b.tbox == id;
        for (size_t k = 0; k < nb; ++k) {
          auto a = analyze(s, page);
          size_t seen = 0;
          for (size_t bi = 0; bi < a->blocks.size(); ++bi) {
            auto& b = a->blocks[bi];
            if (b.tbox != id || seen++ != k) continue;
            if (b.reason) break;
            inner_apply(e, page, (int)bi, own_spec(*a, b, true), "O texto da caixa não pôde ser refeito.");
            break;
          }
        }
        if (tbox_text(s, page, id) != before_txt) throw std::runtime_error("Refazer as linhas da caixa mudaria o texto; nada foi alterado.");
      }
      double th = tbox_text_h(s, page, id);
      if (th > 0) tbox_fit(s, page, id, th);
      s.undo.resize(n0);
      r = find_by_id(s, page, id);
    }
    // disposição do texto: refaz os parágrafos que encostam no lugar antigo ou novo
    if (!sp.del && (wrap_mode(o) || !sp.wrap.empty() || (o.ours && p.getKey("/Wr").isName() && wrap_mode(o) == 0))) {
      long long id = obj_id(p);
      auto sc2 = scan_objects(s, page);
      int ni = find_by_id(s, page, id);
      int nmode = ni >= 0 ? wrap_mode(sc2->objs[(size_t)ni]) : 0;
      if (wrap_mode(o) || nmode) {
        double dist = std::max(numv(p.getKey("/Wd"), 9), 0.0) + 2;
        std::vector<R> regions;
        auto grow = [&](R r) {
          r.x0 -= dist, r.y0 -= dist, r.x1 += dist, r.y1 += dist;
          regions.push_back(r);
        };
        if (wrap_mode(o)) grow(o.vbox);
        if (ni >= 0 && nmode) grow(sc2->objs[(size_t)ni].vbox);
        if (ni >= 0 && !nmode) grow(sc2->objs[(size_t)ni].vbox);  // deixou de desviar: as linhas voltam
        size_t n0 = s.undo.size();
        std::u32string before_txt = page_chars(s, page);
        std::set<std::u32string> done;
        // chave estável do parágrafo: texto + ordem entre os de texto igual (de cima para baixo)
        auto bkey = [](Analysis& an, size_t bi) {
          auto txt = [&](size_t k) {
            std::u32string t;
            for (auto& rr : block_runs(an, an.blocks[k])) t += rr.text;
            return t;
          };
          std::u32string t = txt(bi);
          int ord = 0;
          for (size_t k = 0; k < an.blocks.size(); ++k)
            if (k != bi && an.blocks[k].box.y1 > an.blocks[bi].box.y1 && txt(k) == t) ++ord;
          return t + U"#" + std::u32string(1, (char32_t)(0x100 + ord));
        };
        for (int round = 0; round < 80; ++round) {
          auto a = analyze(s, page);
          std::vector<WrapObs> ws;
          wrap_obstacles(s, page, ws);
          int pick = -1;
          double top = -1e18;
          for (size_t bi = 0; bi < a->blocks.size(); ++bi) {
            auto& b = a->blocks[bi];
            if (b.reason || b.frame >= 0 || b.cell >= 0 || b.tbox >= 0) continue;
            bool hit = false;
            for (auto& rg : regions) hit = hit || b.box.touches(rg);
            // parágrafo empurrado por um objeto: o espaço até a posição natural conta
            if (b.nat > b.first_base + 0.5) {
              R nb = b.box;
              nb.y1 = std::max(nb.y1, b.nat + b.size);
              for (auto& rg : regions) hit = hit || nb.touches(rg);
            }
            // texto que subiu/desceu para perto de outro objeto com disposição
            for (auto& w : ws) {
              R wr = w.box;
              wr.x0 -= w.dist, wr.x1 += w.dist, wr.y0 -= w.dist, wr.y1 += w.dist;
              hit = hit || b.box.touches(wr);
            }
            if (!hit) continue;
            std::u32string key = bkey(*a, bi);
            if (done.count(key)) continue;
            if (b.box.y1 > top) top = b.box.y1, pick = (int)bi;
          }
          if (pick < 0) break;
          auto& b = a->blocks[(size_t)pick];
          done.insert(bkey(*a, (size_t)pick));
          if (getenv("FILUME_WRAP_DEBUG")) fprintf(stderr, "wrap pick B%d [%.1f %.1f] nat=%.1f\n", pick, b.box.y0, b.box.y1, b.nat);
          inner_apply(e, page, pick, own_spec(*a, b, true), "A disposição do texto não pôde ser aplicada; nada foi alterado.");
          // o que desceu ou subiu também pode encostar no objeto
          auto a2 = analyze(s, page);
          (void)a2;
        }
        if (page_chars(s, page) != before_txt) throw std::runtime_error("Refazer as linhas em volta do objeto mudaria o texto; nada foi alterado.");
        s.undo.resize(n0);
        r = find_by_id(s, page, id);
      }
    }
    s.undo.push_back(before);
    s.redo.clear();
    return r;
  } catch (std::exception& ex) {
    restore(pg, before);
    s.cache.erase(page);
    fl::set_error(ex.what());
    return -2;
  }
}

int32_t fl_edit_insert(FlEdit* e, int32_t page, const char* spec) {
  if (!check_page(e, page) || !spec) return -2;
  Session& s = e->s;
  QH pg = s.pages[(size_t)page];
  Snap before = capture(pg, page, res_objs(pg));
  try {
    auto f = split_tabs(spec);
    auto d = [&](size_t i) { return i < f.size() ? std::strtod(f[i].c_str(), nullptr) : 0.0; };
    Disp disp = disp_of(pg);
    QH res = ensure_res(s, pg);
    QH p = QH::newDictionary();
    p.replaceKey("/Id", QH::newInteger(new_id(s)));
    p.replaceKey("/P", marr(M{}));
    p.replaceKey("/C0", marr(M{}));
    p.replaceKey("/Cl", marr(M{}));
    p.replaceKey("/St", QH::newString(""));
    int r = -2;
    if (!f.empty() && f[0] == "image" && f.size() >= 2) {
      int w = 0, h = 0;
      QH im = image_from_file(s, unesc(f[1]), w, h);
      QH xo = ensure_sub(res, "/XObject");
      std::string n = fresh_name(xo, "FlIm", s.counter);
      xo.replaceKey(n, im);
      // tamanho: o pedido, ou metade da largura da página mantendo a proporção
      double fw = d(4), fh = d(5);
      double ar = (double)w / std::max(1, h);
      if (fw <= 0) {
        fw = std::min(disp.W() * 0.5, w * 0.75);
        fh = fw / ar;
        if (fh > disp.H() * 0.6) fh = disp.H() * 0.6, fw = fh * ar;
      } else if (fh <= 0) {
        fh = fw / ar;
      }
      M L = frame_matrix(new_frame(disp, d(2), d(3), fw, fh), disp);
      p.replaceKey("/K", QH::newName("/img"));
      p.replaceKey("/L", marr(L));
      p.replaceKey("/C0", marr(L));
      p.replaceKey("/X", QH::newName(n));
      QH in = s.q.newStream();
      in.replaceStreamData(n + " Do\n", QH::newNull(), QH::newNull());
      p.replaceKey("/In", in);
      // /C0 é a CTM em que o conteúdo é desenhado: o quadrado unitário vira a moldura
      r = insert_props(s, page, p);
    } else if (!f.empty() && f[0] == "shape" && f.size() >= 2) {
      std::string type = f[1];
      static const std::set<std::string> ok = {"rect", "rrect", "ellipse", "line", "arrow", "triangle"};
      if (!ok.count(type)) throw std::runtime_error("Forma desconhecida.");
      double fw = d(4) > 0 ? d(4) : 144, fh = d(5) > 0 ? d(5) : ((type == "line" || type == "arrow") ? 0 : 96);
      Frame fr = new_frame(disp, d(2), d(3), fw, std::max(fh, 0.0));
      M L = frame_matrix(fr, disp);
      p.replaceKey("/K", QH::newName("/shape"));
      p.replaceKey("/Sh", QH::newName("/" + type));
      p.replaceKey("/L", marr(L));
      if (type != "line" && type != "arrow") p.replaceKey("/Fi", rgb_arr(0.27, 0.45, 0.77));
      p.replaceKey("/Sk", rgb_arr(type == "line" || type == "arrow" ? 0.1 : 0.18, type == "line" || type == "arrow" ? 0.1 : 0.33, type == "line" || type == "arrow" ? 0.1 : 0.6));
      p.replaceKey("/Lw", QH::newReal(type == "line" || type == "arrow" ? 2 : 1.5, 2));
      r = insert_props(s, page, p);
    } else if (!f.empty() && f[0] == "text") {
      // caixa de texto: objeto /tbox com um parágrafo do FiLume dentro (sistema local da caixa)
      if (disp.rot != 0) throw std::runtime_error("Caixa de texto em página girada ainda não é suportada.");
      double w = d(3) > 0 ? d(3) : 200, pad = 7.2;
      double h0 = pad / 2 + 12 * 1.2 + pad / 2;
      M L = frame_matrix(new_frame(disp, d(1), d(2), w, h0), disp);
      QH fonts = ensure_sub(res, "/Font");
      std::string fn;
      for (auto& k : fonts.getKeys()) {
        QH fo = fonts.getKey(k);
        if (fo.isDictionary() && fo.getKey("/BaseFont").isName() && fo.getKey("/BaseFont").getName() == "/Helvetica" &&
            !fo.hasKey("/FontDescriptor") && fo.getKey("/Encoding").isName() && fo.getKey("/Encoding").getName() == "/WinAnsiEncoding")
          fn = k;
      }
      if (fn.empty()) {
        fn = fresh_name(fonts, "FlHv", s.counter);
        fonts.replaceKey(fn, s.q.makeIndirectObject(QH::parse("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>")));
      }
      double base = -(pad / 2 + 12 * 0.95);
      std::string txt = "/FiLume << /Al /L /BB [" + num(pad) + " " + num(w - pad) + "] >> BDC\nq\nBT\n" + fn + " 12 Tf\n0 g\n1 0 0 1 " +
                        num(pad) + " " + num(base) + " Tm\n(Texto) Tj\nET\nQ\nEMC\n";
      p.replaceKey("/K", QH::newName("/tbox"));
      p.replaceKey("/L", marr(L));
      p.replaceKey("/Pd", QH::newReal(pad, 2));
      QH in = s.q.newStream();
      in.replaceStreamData(txt, QH::newNull(), QH::newNull());
      p.replaceKey("/In", in);
      if (insert_props(s, page, p) < 0) throw std::runtime_error("A caixa de texto não pôde ser criada.");
      // devolve o parágrafo (índice em fl_edit_blocks): o editor de texto abre nele
      auto a = analyze(s, page);
      long long id = obj_id(p);
      r = -2;
      for (size_t bi = 0; bi < a->blocks.size(); ++bi)
        if (a->blocks[bi].tbox == id && !a->blocks[bi].reason) r = (int)bi;
      if (r < 0) throw std::runtime_error("A caixa de texto não pôde ser criada.");
    } else {
      throw std::runtime_error("Pedido de inserção inválido.");
    }
    if (r < 0) throw std::runtime_error("O objeto inserido não foi encontrado na página.");
    s.undo.push_back(before);
    s.redo.clear();
    return r;
  } catch (std::exception& ex) {
    restore(pg, before);
    s.cache.erase(page);
    fl::set_error(ex.what());
    return -2;
  }
}

int32_t fl_edit_object_copy(FlEdit* e, int32_t page, int32_t id, int32_t dest, double dx, double dy) {
  if (!check_page(e, page) || !check_page(e, dest)) return -2;
  Session& s = e->s;
  QH pg = s.pages[(size_t)page], dpg = s.pages[(size_t)dest];
  Snap before = capture(dpg, dest, res_objs(dpg));
  try {
    auto sc = scan_objects(s, page);
    if (id < 0 || id >= (int32_t)sc->objs.size()) throw std::runtime_error("Objeto inválido.");
    const Obj& o = sc->objs[(size_t)id];
    QH sres = page_res(pg);
    QH p = o.ours ? clone_props(o.props) : wrap_props(s, *sc, o, sres);
    sync_inner(s, *sc, o, p);
    p.replaceKey("/Id", QH::newInteger(new_id(s)));
    p.replaceKey("/Cl", marr(M{}));
    // deslocamento (tela -> página)
    Disp dd = disp_of(dpg);
    M D = disp_matrix(dd), Di = minv(D);
    double x0, y0, x1, y1;
    Di.apply(0, 0, x0, y0);
    Di.apply(dx, dy, x1, y1);
    M T{1, 0, 0, 1, x1 - x0, y1 - y0};
    if (p.getKey("/K").isName() && (p.getKey("/K").getName() == "/shape" || p.getKey("/K").getName() == "/tbox"))
      p.replaceKey("/L", marr(arrm(p.getKey("/L")) * T));
    else
      p.replaceKey("/P", marr(arrm(p.getKey("/P")) * T));
    if (dest != page) {
      // recursos usados pelo conteúdo vão junto (renomeados se o nome já existir)
      std::vector<Tok> toks = stream_tokens(p.getKey("/In"));
      std::set<std::pair<std::string, std::string>> names;
      collect_names(toks, names);
      QH st = p.getKey("/St");
      if (st.isString() && !st.getStringValue().empty()) {
        QH tmp = s.q.newStream();
        tmp.replaceStreamData(st.getStringValue(), QH::newNull(), QH::newNull());
        collect_names(stream_tokens(tmp), names);
      }
      for (const char* k : {"/X", "/Dst", "/Src", "/X0"})
        if (p.getKey(k).isName()) names.insert({"/XObject", p.getKey(k).getName()});
      QH dres = ensure_res(s, dpg);
      std::map<std::string, std::string> ren;
      for (auto& [cat, n] : names) {
        QH v = res_entry(sres, cat.c_str(), n);
        if (!v || v.isNull()) continue;
        QH dc = ensure_sub(dres, cat.c_str());
        QH cur = dc.getKey(n);
        if (cur && !cur.isNull()) {
          if (cur.isIndirect() && v.isIndirect() && cur.getObjGen() == v.getObjGen()) continue;
          std::string nn = fresh_name(dc, "FlCp", s.counter);
          dc.replaceKey(nn, v);
          ren[cat + n] = nn;
        } else {
          dc.replaceKey(n, v);
        }
      }
      if (!ren.empty()) {
        auto sub = [&](std::vector<Tok>& ts) {
          std::string o2;
          for (auto& t : ts) {
            for (auto& a : t.args)
              if (a.isName())
                for (const char* cat : {"/XObject", "/ExtGState", "/ColorSpace", "/Shading", "/Font", "/Pattern", "/Properties"}) {
                  auto it = ren.find(std::string(cat) + a.getName());
                  if (it != ren.end()) {
                    a = QH::newName(it->second);
                    break;
                  }
                }
            o2 += tok_text(t);
          }
          return o2;
        };
        QH in = s.q.newStream();
        in.replaceStreamData(sub(toks), QH::newNull(), QH::newNull());
        p.replaceKey("/In", in);
        if (st.isString() && !st.getStringValue().empty()) {
          QH tmp = s.q.newStream();
          tmp.replaceStreamData(st.getStringValue(), QH::newNull(), QH::newNull());
          auto ts = stream_tokens(tmp);
          p.replaceKey("/St", QH::newString(sub(ts)));
        }
        for (const char* k : {"/X", "/Dst", "/Src", "/X0"})
          if (p.getKey(k).isName()) {
            auto it = ren.find("/XObject" + p.getKey(k).getName());
            if (it != ren.end()) p.replaceKey(k, QH::newName(it->second));
          }
      }
    }
    int r = insert_props(s, dest, p);
    if (r < 0) throw std::runtime_error("A cópia não foi encontrada na página.");
    s.undo.push_back(before);
    s.redo.clear();
    return r;
  } catch (std::exception& ex) {
    restore(dpg, before);
    s.cache.erase(dest);
    fl::set_error(ex.what());
    return -2;
  }
}

}  // extern "C"
