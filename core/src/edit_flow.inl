// Fase 4.3: texto que passa para a página seguinte (como no Word).
//
// O PDF não diz que um parágrafo continua na página seguinte; o fluxo é
// deduzido: cabeçalhos e rodapés que se repetem nas páginas vizinhas ficam
// fixos; o resto é o "corpo". Quando uma edição faz o corpo passar do limite
// de baixo, as linhas que sobram vão para o topo do corpo da página seguinte
// (que desce o que tinha), em cascata, até um espaço livre absorver. Um
// parágrafo pode ser dividido entre as páginas (no mínimo 2 linhas de cada
// lado). Se a cascata chega ao fim do documento, entra uma página nova com o
// mesmo cabeçalho/rodapé (números atualizados). Tudo vira um passo só de
// desfazer, e o texto do corpo é conferido antes e depois.
//
// Incluído no fim de edit.cpp (mesma unidade de compilação).

namespace {

std::u32string digits_norm(const std::u32string& t) {
  std::u32string o;
  // cada número vira um "#" só ("Página 9" e "Página 10" são o mesmo rodapé)
  for (char32_t c : t) {
    bool d = c >= U'0' && c <= U'9';
    if (!d) o += c;
    else if (o.empty() || o.back() != U'#') o += U'#';
  }
  return o;
}

std::u32string block_plain(const Analysis& a, const Block& b) {
  std::u32string t;
  for (auto& r : block_runs(a, b)) t += r.text;
  return t;
}

struct HFItem {
  R box;
  std::u32string text;
};

struct FlowPage {
  bool ok = false;
  std::string why;
  double top = 0;     // topo do corpo (y1 do bloco mais alto)
  double limit = 0;   // o corpo não passa abaixo daqui
  double pitch = 12;
  double para_adv = 0;  // distância típica entre a última linha de um parágrafo e a 1ª do seguinte
  std::vector<HFItem> hf;   // cabeçalho/rodapé (texto)
  std::vector<R> deco;      // desenhos/imagens abaixo do limite (filetes do rodapé…)
  bool continues = false;   // o último parágrafo continua na página seguinte
  bool ended = true;        // o último parágrafo termina em fim de frase
  bool head = false;        // o corpo começa por um título (seção que abre página)
};

// Bloco com cara de título: poucas linhas, letra maior que o corpo ou em
// negrito quando o corpo não é.
bool heading_like(const Analysis& a, const Block& b, double body_size, bool body_bold) {
  if (b.lines.size() > 3 || b.size <= 0) return false;
  if (body_size > 0 && b.size > body_size * 1.12) return true;
  size_t n = 0, nb = 0;
  for (int li : b.lines)
    for (int gi : a.lines[(size_t)li].g) {
      int f = a.glyphs[(size_t)gi].font;
      ++n;
      if (f >= 0 && f < (int)a.fonts.size() && a.fonts[(size_t)f].bold) ++nb;
    }
  return !body_bold && n > 0 && nb * 10 >= n * 8;
}

bool is_hf(const FlowPage& fp, const Analysis& a, const Block& b) {
  std::u32string t = digits_norm(block_plain(a, b));
  for (auto& h : fp.hf)
    if (std::fabs(h.box.y0 - b.box.y0) < 1.0 && std::fabs(h.box.x0 - b.box.x0) < 40 && h.text == t) return true;
  return false;
}

bool body_block(const FlowPage& fp, const Analysis& a, const Block& b) {
  return b.frame < 0 && b.tbox < 0 && !b.lines.empty() && !is_hf(fp, a, b);
}

// linhas de um bloco, de cima para baixo
double line_bottom(const Analysis& a, int li) {
  auto& L = a.lines[(size_t)li];
  return L.y + L.desc;
}

// Cabeçalho/rodapé: blocos perto das bordas que se repetem (mesma posição,
// mesmo texto a menos dos números) numa página vizinha.
void find_hf(Session& s, int page, const Analysis& a, FlowPage& fp) {
  double H = a.crop.y1 - a.crop.y0;
  std::vector<std::shared_ptr<Analysis>> nb;
  for (int d : {-1, 1, -2, 2}) {
    int q = page + d;
    if (q >= 0 && q < (int)s.pages.size()) nb.push_back(analyze(s, q));
  }
  for (auto& b : a.blocks) {
    if (b.lines.empty() || b.frame >= 0) continue;
    bool edge = b.box.y0 > a.crop.y1 - 0.14 * H || b.box.y1 < a.crop.y0 + 0.14 * H;
    if (!edge) continue;
    std::u32string t = digits_norm(block_plain(a, b));
    bool rep = false;
    for (auto& o : nb) {
      for (auto& c : o->blocks)
        if (std::fabs(c.box.y0 - b.box.y0) < 1.5 && std::fabs(c.box.y1 - b.box.y1) < 1.5 && digits_norm(block_plain(*o, c)) == t) {
          rep = true;
          break;
        }
      if (rep) break;
    }
    // documento de uma página: bem na borda e menor que o corpo
    if (!rep && nb.empty()) rep = b.box.y0 > a.crop.y1 - 0.07 * H || b.box.y1 < a.crop.y0 + 0.07 * H;
    if (rep) fp.hf.push_back({b.box, t});
  }
  // um subtítulo que se repete ("6.1 FINALIDADE", "7.1 FINALIDADE"…) não é
  // cabeçalho: o cabeçalho fica acima de todo o corpo e o rodapé abaixo
  std::vector<HFItem> keep;
  double mid = (a.crop.y0 + a.crop.y1) / 2;
  // tamanho do texto corrido (parágrafos de mais de uma linha)
  std::vector<double> sizes;
  for (auto& b : a.blocks)
    if (b.lines.size() >= 2 && b.frame < 0) sizes.push_back(b.size);
  std::sort(sizes.begin(), sizes.end());
  double body_size = sizes.empty() ? 0 : sizes[sizes.size() / 2];
  for (auto& h : fp.hf) {
    bool top = h.box.y0 > mid, good = true;
    // título repetido ("Capítulo 1", "Capítulo 2"…) é maior que o corpo
    for (auto& b : a.blocks)
      if (std::fabs(b.box.y0 - h.box.y0) < 0.5 && std::fabs(b.box.x0 - h.box.x0) < 0.5 && body_size > 0 && b.size > body_size * 1.15)
        good = false;
    for (auto& b : a.blocks) {
      if (b.lines.empty() || b.frame >= 0) continue;
      bool isit = false;
      for (auto& o : fp.hf)
        if (std::fabs(o.box.y0 - b.box.y0) < 0.5 && std::fabs(o.box.x0 - b.box.x0) < 0.5) isit = true;
      if (isit) continue;
      if (top ? b.box.y0 > h.box.y1 - 0.5 : b.box.y1 < h.box.y0 + 0.5) {
        good = false;
        break;
      }
    }
    if (good) keep.push_back(h);
  }
  fp.hf.swap(keep);
}

FlowPage flow_page(Session& s, int page) {
  FlowPage fp;
  auto a = analyze(s, page);
  double W = a->crop.x1 - a->crop.x0, H = a->crop.y1 - a->crop.y0;
  if (a->rotate % 180 != 0 || W > H * 1.05) {
    fp.why = "página deitada";
    return fp;
  }
  find_hf(s, page, *a, fp);
  {
    // colunas no corpo (cabeçalho/rodapé com esquerda e direita não contam)
    std::vector<const Block*> bb;
    for (auto& b : a->blocks)
      if (b.cell < 0 && body_block(fp, *a, b)) bb.push_back(&b);
    for (size_t i = 0; i < bb.size(); ++i)
      for (size_t j = i + 1; j < bb.size(); ++j) {
        auto& p = bb[i]->box;
        auto& q = bb[j]->box;
        double vo = std::min(p.y1, q.y1) - std::max(p.y0, q.y0);
        double hmin = std::min(p.y1 - p.y0, q.y1 - q.y0);
        if (vo > 0.5 * hmin && (p.x1 < q.x0 || q.x1 < p.x0)) {
          fp.why = "colunas";
          return fp;
        }
      }
  }
  // corpo desta página e das vizinhas: o topo mais alto e o fim mais baixo
  double top = -1e18, low = 1e18, foot = -1e18;
  int nbody = 0;
  std::vector<double> sizes;
  for (auto& b : a->blocks) {
    if (!body_block(fp, *a, b)) {
      if (is_hf(fp, *a, b) && b.box.y1 < a->crop.y0 + 0.5 * H) foot = std::max(foot, b.box.y1);
      continue;
    }
    ++nbody;
    top = std::max(top, b.box.y1);
    low = std::min(low, b.box.y0);
    sizes.push_back(b.pitch > 0 ? b.pitch : 1.2 * b.size);
  }
  if (nbody == 0) {
    fp.why = "sem texto";
    return fp;
  }
  std::sort(sizes.begin(), sizes.end());
  fp.pitch = sizes[sizes.size() / 2];
  for (int d : {-1, 1}) {
    int q = page + d;
    if (q < 0 || q >= (int)s.pages.size()) continue;
    auto o = analyze(s, q);
    if (std::fabs((o->crop.x1 - o->crop.x0) - W) > 1 || std::fabs((o->crop.y1 - o->crop.y0) - H) > 1) continue;
    FlowPage tmp;
    tmp.hf = fp.hf;
    for (auto& b : o->blocks) {
      if (b.lines.empty() || b.frame >= 0 || b.tbox >= 0) continue;
      bool hf = false;
      for (auto& h : fp.hf)
        if (std::fabs(h.box.y0 - b.box.y0) < 1.5 && std::fabs(h.box.y1 - b.box.y1) < 1.5) hf = true;
      if (hf) continue;
      top = std::max(top, b.box.y1);
      low = std::min(low, b.box.y0);
    }
  }
  fp.top = top;
  // margem de baixo: o corpo mais baixo visto; sem página cheia por perto,
  // a mesma margem do topo (e longe do rodapé)
  double alt = a->crop.y0 + (a->crop.y1 - top);
  fp.limit = std::min(low, alt);
  if (foot > -1e17) fp.limit = std::max(fp.limit, foot + fp.pitch);
  // distância entre parágrafos (linha de base a linha de base)
  std::vector<const Block*> body;
  for (auto& b : a->blocks)
    if (body_block(fp, *a, b)) body.push_back(&b);
  std::sort(body.begin(), body.end(), [](const Block* p, const Block* q) { return p->box.y1 > q->box.y1; });
  std::vector<double> advs;
  for (size_t i = 1; i < body.size(); ++i) {
    double ly = a->lines[(size_t)body[i - 1]->lines.back()].y, fy = a->lines[(size_t)body[i]->lines.front()].y;
    if (ly > fy) advs.push_back(ly - fy);
  }
  std::sort(advs.begin(), advs.end());
  fp.para_adv = advs.empty() ? 1.6 * fp.pitch : advs[advs.size() / 2];
  // desenhos e imagens abaixo do limite (rodapé)
  for (auto& p : a->paths)
    if (p.box.y1 < fp.limit + 0.5 && !p.clip) fp.deco.push_back(p.box);
  for (auto& im : a->images)
    if (im.box.y1 < fp.limit + 0.5) fp.deco.push_back(im.box);
  // o corpo começa por um título?
  if (body.size() >= 2) {
    std::vector<double> sizes;
    size_t nb = 0, ng = 0;
    for (auto* b : body) {
      if (b->lines.size() >= 2) sizes.push_back(b->size);
      for (int li : b->lines)
        for (int gi : a->lines[(size_t)li].g) {
          int f = a->glyphs[(size_t)gi].font;
          ++ng;
          if (f >= 0 && f < (int)a->fonts.size() && a->fonts[(size_t)f].bold) ++nb;
        }
    }
    std::sort(sizes.begin(), sizes.end());
    double bs = sizes.empty() ? 0 : sizes[sizes.size() / 2];
    fp.head = heading_like(*a, *body.front(), bs, ng > 0 && nb * 2 > ng);
  }
  // o último parágrafo continua na página seguinte?
  if (!body.empty()) {
    const Block& lb = *body.back();
    bool full = lb.box.y0 < fp.limit + 1.6 * fp.pitch;
    std::u32string t = block_plain(*a, lb);
    while (!t.empty() && (t.back() == U' ' || t.back() == U'\n')) t.pop_back();
    char32_t c = t.empty() ? U'.' : t.back();
    bool ended = c == U'.' || c == U'!' || c == U'?' || c == U':' || c == U';' || c == 0x2026 || c == U')' || c == U'"' ||
                 c == 0x201D || c == U'\'';
    fp.ended = ended;
    if (full && !ended && page + 1 < (int)s.pages.size()) {
      auto n = analyze(s, page + 1);
      const Block* first = nullptr;
      for (auto& b : n->blocks)
        if (body_block(fp, *n, b) && (!first || b.box.y1 > first->box.y1)) first = &b;
      if (first) {
        std::u32string ft = block_plain(*n, *first);
        char32_t f0 = ft.empty() ? U'A' : ft[0];
        bool lower = (f0 >= U'a' && f0 <= U'z') || (f0 >= 0xDF && f0 <= 0xFF);
        fp.continues = lower;
      }
    }
  }
  fp.ok = true;
  return fp;
}

// Documento com estrutura de "documento": a maioria das páginas tem corpo de uma coluna.
bool flow_doc_ok(Session& s) {
  int n = (int)s.pages.size();
  if (n == 0) return false;
  int samples = 0, good = 0;
  int step = std::max(1, n / 10);
  for (int p = 0; p < n && samples < 12; p += step) {
    ++samples;
    FlowPage fp = flow_page(s, p);
    if (!fp.ok) {
      if (std::getenv("FILUME_FLOW_DEBUG")) std::fprintf(stderr, "fluxo p%d: %s\n", p, fp.why.c_str());
      continue;
    }
    auto a = analyze(s, p);
    int nb = 0;
    for (auto& b : a->blocks) nb += body_block(fp, *a, b) ? 1 : 0;
    if (nb >= 2) ++good;
    if (std::getenv("FILUME_FLOW_DEBUG"))
      std::fprintf(stderr, "fluxo p%d ok=%d corpo=%d hf=%zu topo=%.1f limite=%.1f adv=%.1f cont=%d tit=%d fim=%d %s\n", p, fp.ok, nb, fp.hf.size(),
                   fp.top, fp.limit, fp.para_adv, fp.continues, fp.head, fp.ended, fp.why.c_str());
  }
  return good * 10 >= samples * 6;
}

struct FlowItem {
  std::string spec;   // especificação do trecho (A + R)
  bool cont = false;  // continuação de parágrafo (sem recuo de 1ª linha)
  double x0 = 0, x1 = 0, size = 12, pitch = 14, asc = 9;
  double adv = 0;     // linha de base do item anterior até a 1ª deste (original)
  double last_y = 0, first_y = 0;
  int align = AL_LEFT;
  double indent = 0;
};

// Grava um plano na página (como fl_edit_apply, sem formulário).
void commit_plan(Session& s, int page, const Analysis& a, const Plan& plan, const std::set<NewFont*>& used) {
  QH pg = s.pages[(size_t)page];
  Analysis scratch;
  scratch.fonts = a.fonts;
  scratch.font_by_res = a.font_by_res;
  Walker w(s, pg, scratch, &plan);
  QPDFPageObjectHelper(pg).parseContents(&w);
  std::string content = w.result();
  if (!plan.append.empty()) content = "q\n" + content + "\nQ\n" + plan.append;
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
  for (NewFont* nf : used) {
    std::string rn = res_name(s, nf, page);
    QH cur = fonts.getKey(rn);
    if (cur && !cur.isNull() && !(cur.isIndirect() && cur.getObjGen() == nf->type0.getObjGen()))
      throw std::runtime_error("Conflito de nome de fonte na página.");
    fonts.replaceKey(rn, nf->type0);
  }
  QH ns = s.q.newStream();
  ns.replaceStreamData(content, QH::newNull(), QH::newNull());
  pg.replaceKey("/Contents", ns);
  s.cache.erase(page);
}

// recursos de fonte de outra página: o texto que vem de lá usa as mesmas fontes
QH page_font(QH pg, const std::string& name) {
  QH res = pg.getKey("/Resources");
  if (!res.isDictionary()) return QH();
  QH f = res.getKey("/Font");
  if (!f.isDictionary()) return QH();
  return f.getKey("/" + name);
}

// Garante que as fontes de origem dos trechos existam na página `page` (mesmo
// objeto); renomeia o recurso se o nome já é de outra fonte.
void import_fonts(Session& s, int from, int page, Analysis& a, Spec& sp) {
  QH src = s.pages[(size_t)from], dst = s.pages[(size_t)page];
  for (auto& r : sp.runs) {
    if (r.srcfont.empty()) continue;
    QH f = page_font(src, r.srcfont);
    if (!f || f.isNull()) {
      r.srcfont.clear();
      continue;
    }
    QH have = page_font(dst, r.srcfont);
    std::string name = r.srcfont;
    if (have && !have.isNull() && !(have.isIndirect() && f.isIndirect() && have.getObjGen() == f.getObjGen())) {
      name = "FlFx" + std::to_string(f.isIndirect() ? f.getObjGen().getObj() : ++s.counter);
      have = page_font(dst, name);
    }
    if (!have || have.isNull()) {
      QH res = dst.getKey("/Resources");
      if (!res.isDictionary()) {
        res = QH::newDictionary();
        dst.replaceKey("/Resources", res);
      } else if (!res.isIndirect()) {
        res = res.shallowCopy();
        dst.replaceKey("/Resources", res);
      } else {
        res = res.shallowCopy();  // recursos compartilhados: cópia só para esta página
        dst.replaceKey("/Resources", res);
      }
      QH fd = res.getKey("/Font").isDictionary() ? res.getKey("/Font").shallowCopy() : QH::newDictionary();
      fd.replaceKey("/" + name, f);
      res.replaceKey("/Font", fd);
    }
    r.srcfont = name;
    if (!a.font_by_res.count("/" + name)) {
      int idx = (int)a.fonts.size();
      a.fonts.push_back(load_pfont("/" + name, f));
      a.font_by_res["/" + name] = idx;
    }
  }
}

Block sub_block(const Analysis& a, const Block& b, size_t from, size_t to) {
  Block o = b;
  o.lines.assign(b.lines.begin() + (long)from, b.lines.begin() + (long)to);
  o.hard.assign(b.hard.begin() + (long)std::min(from, b.hard.size()), b.hard.begin() + (long)std::min(to, b.hard.size()));
  o.box = R();
  for (int li : o.lines) {
    auto& L = a.lines[(size_t)li];
    o.box.add(L.x0, L.y + L.desc);
    o.box.add(L.x1, L.y + L.asc);
  }
  if (!o.lines.empty()) o.first_base = a.lines[(size_t)o.lines.front()].y;
  if (from > 0) {
    o.indent = 0;
    o.mkind = 0;
    o.mtext.clear();
  }
  return o;
}

std::string spec_of(const Analysis& a, const Block& b, bool rewrap) {
  std::string sp = own_spec(a, b, rewrap);
  // item de lista: o marcador vai como texto no começo
  if (b.mkind > 0 && !b.mtext.empty()) {
    size_t p = sp.find("\nR\t");
    if (p != std::string::npos) {
      auto f = split_tabs(sp.substr(p + 1, sp.find('\n', p + 1) - p - 1));
      if (f.size() >= 9) {
        std::string nl = sp.substr(p + 1, sp.find('\n', p + 1) - p - 1);
        size_t tpos = 0;
        for (int k = 0; k < 8; ++k) tpos = nl.find('\t', tpos) + 1;
        nl.insert(tpos, esc(utf8(b.mtext)) + " ");
        sp = sp.substr(0, p + 1) + nl + sp.substr(sp.find('\n', p + 1));
      }
    }
  }
  return sp;
}

bool has_links(const std::string& spec) {
  size_t s = 0;
  while ((s = spec.find("\nR\t", s)) != std::string::npos) {
    size_t e = spec.find('\n', s + 1);
    std::string line = spec.substr(s + 1, e == std::string::npos ? std::string::npos : e - s - 1);
    auto f = split_tabs(line);
    if (f.size() >= 10 && f[9] != "-" && !f[9].empty()) return true;
    s = s + 1;
  }
  return false;
}

std::u32string sorted_chars(const std::u32string& t) {
  std::u32string o;
  for (char32_t c : t)
    if (c != U' ' && c != U'\n' && c != U'\t' && c != 0xA0 && c != 0xAD && c != U'-' && c != 0x2010) o += c;
  std::sort(o.begin(), o.end());
  return o;
}

std::u32string spec_chars(const std::string& spec) {
  Spec sp;
  std::string err;
  std::u32string t;
  if (parse_spec(spec, sp, err))
    for (auto& r : sp.runs) t += r.text;
  return t;
}

// Troca os números de página (e o total) de um texto de cabeçalho/rodapé.
std::u32string counters_shifted(const std::u32string& t, long long dp, long long dt) {
  std::vector<std::pair<size_t, size_t>> runs;
  for (size_t p = 0; p < t.size();) {
    if (t[p] >= U'0' && t[p] <= U'9') {
      size_t q = p;
      while (q < t.size() && t[q] >= U'0' && t[q] <= U'9') ++q;
      runs.push_back({p, q});
      p = q;
    } else {
      ++p;
    }
  }
  if (runs.empty() || runs.size() > 3) return t;
  auto low = [](std::u32string x) {
    for (auto& c : x) {
      if (c >= U'A' && c <= U'Z') c += 32;
      if (c >= 0xC0 && c <= 0xDE && c != 0xD7) c += 32;
    }
    return x;
  };
  auto trim = [](std::u32string x) {
    while (!x.empty() && (x.back() == U' ' || x.back() == 0xA0)) x.pop_back();
    size_t i = 0;
    while (i < x.size() && (x[i] == U' ' || x[i] == 0xA0)) ++i;
    return x.substr(i);
  };
  auto ends_with = [](const std::u32string& x, const std::u32string& w) {
    if (x.size() < w.size()) return false;
    if (x.compare(x.size() - w.size(), w.size(), w) != 0) return false;
    size_t k = x.size() - w.size();
    return k == 0 || !((x[k - 1] >= U'a' && x[k - 1] <= U'z') || x[k - 1] >= 0xC0);
  };
  // o que sobra sem os números é só enfeite? ("- 7 -", "7 / 20", "7 de 20")
  std::u32string rest;
  {
    size_t last = 0;
    for (auto& r : runs) rest += t.substr(last, r.first - last) + U" ", last = r.second;
    rest += t.substr(last);
  }
  std::u32string rl = low(rest);
  bool bare = true;
  for (size_t i = 0; i < rl.size(); ++i) {
    char32_t c = rl[i];
    if (c == U' ' || c == U'-' || c == 0x2013 || c == 0x2014 || c == U'|' || c == U'/' || c == U'[' || c == U']' || c == U'(' || c == U')' ||
        c == 0xA0 || c == 0x2022 || c == U'.')
      continue;
    if (rl.compare(i, 2, U"de") == 0 || rl.compare(i, 2, U"of") == 0) {
      ++i;
      continue;
    }
    bare = false;
    break;
  }
  static const std::vector<std::u32string> words = {U"página", U"pagina", U"pág.", U"pág", U"pag.", U"pag", U"page", U"pg.", U"p.",
                                                    U"folha", U"fl.", U"fls."};
  int page_run = -1;
  for (size_t ri = 0; ri < runs.size() && page_run < 0; ++ri) {
    std::u32string before = trim(low(t.substr(ri ? runs[ri - 1].second : 0, runs[ri].first - (ri ? runs[ri - 1].second : 0))));
    for (auto& w : words)
      if (ends_with(before, w)) {
        page_run = (int)ri;
        break;
      }
  }
  if (page_run < 0 && bare && runs.size() <= 2) page_run = 0;
  if (page_run < 0) return t;
  int total_run = -1;
  if (page_run + 1 < (int)runs.size()) {
    std::u32string mid = trim(low(t.substr(runs[(size_t)page_run].second, runs[(size_t)page_run + 1].first - runs[(size_t)page_run].second)));
    if (mid == U"de" || mid == U"/" || mid == U"of" || mid == U"|") total_run = page_run + 1;
  }
  std::u32string nt;
  size_t last = 0;
  for (size_t ri = 0; ri < runs.size(); ++ri) {
    nt += t.substr(last, runs[ri].first - last);
    std::u32string ds = t.substr(runs[ri].first, runs[ri].second - runs[ri].first);
    long long d = (int)ri == page_run ? dp : (int)ri == total_run ? dt : 0;
    if (d != 0 && ds.size() <= 9) {
      long long v = 0;
      for (char32_t c : ds) v = v * 10 + (c - U'0');
      std::string nv = std::to_string(v + d);
      while (nv.size() < ds.size()) nv = "0" + nv;
      for (char c : nv) nt += (char32_t)c;
    } else {
      nt += ds;
    }
    last = runs[ri].second;
  }
  nt += t.substr(last);
  return nt;
}

// O que fica no lugar na página durante o fluxo: rodapé e desenhos abaixo do limite.
struct FixedScope {
  FixedScope(const FlowPage& fp) {
    g_flow_fixed.clear();
    for (auto& h : fp.hf)
      if (h.box.y1 < fp.limit + 0.5) g_flow_fixed.push_back(h.box);
    for (auto& d : fp.deco) g_flow_fixed.push_back(d);
  }
  ~FixedScope() { g_flow_fixed.clear(); }
};

struct FlowCtx {
  int renumbered = 0;
  Session& s;
  FlEdit* e;
  std::map<QPDFObjGen, FlowPage> pages;       // estrutura original de cada página
  std::map<QPDFObjGen, std::u32string> before;  // texto do corpo antes
  std::set<QPDFObjGen> created;
  std::set<int> touched;
  int steps = 0;
  FlowCtx(Session& ss, FlEdit* ee) : s(ss), e(ee) {}

  QPDFObjGen og(int page) { return s.pages[(size_t)page].getObjGen(); }

  FlowPage& info(int page) {
    auto k = og(page);
    auto it = pages.find(k);
    if (it == pages.end()) it = pages.emplace(k, flow_page(s, page)).first;
    return it->second;
  }

  std::u32string body_text(int page) {
    FlowPage& fp = info(page);
    auto a = analyze(s, page);
    std::u32string t;
    for (auto& b : a->blocks)
      if (body_block(fp, *a, b)) t += block_plain(*a, b);
    return t;
  }

  void touch(int page) {
    auto k = og(page);
    if (!before.count(k) && !created.count(k)) before[k] = body_text(page);
    touched.insert(page);
  }

  void mark_dirty(int page) {
    auto a = analyze(s, page);
    FlowPage& fp = info(page);
    Disp d;
    d.crop = a->crop;
    d.rot = a->rotate;
    // o corpo inteiro (o rodapé e o cabeçalho continuam conferidos pixel a pixel)
    R r{a->crop.x0, std::max(a->crop.y0, fp.limit - 3 * fp.pitch), a->crop.x1, std::min(a->crop.y1, fp.top + fp.pitch)};
    for (auto& b : a->blocks)
      if (body_block(fp, *a, b)) r.add(b.box.x0, b.box.y0), r.add(b.box.x1, b.box.y1);
    s.pending_dirty[page] += "D\t" + d.rect(r) + "\n";
    s.flow_events += "P\t" + std::to_string(page) + "\n";
  }

  // Tira o que passou do limite de baixo; devolve os trechos (na ordem) para a página seguinte.
  bool spill(int page, std::vector<FlowItem>& items, std::string& why) {
    FlowPage& fp = info(page);
    auto a = analyze(s, page);
    std::vector<int> body;
    for (size_t i = 0; i < a->blocks.size(); ++i)
      if (body_block(fp, *a, a->blocks[i])) body.push_back((int)i);
    std::sort(body.begin(), body.end(), [&](int p, int q) { return a->blocks[(size_t)p].box.y1 > a->blocks[(size_t)q].box.y1; });
    double lim = fp.limit - 0.5;
    int k = -1;
    for (size_t i = 0; i < body.size(); ++i)
      if (a->blocks[(size_t)body[i]].box.y0 < lim) {
        k = (int)i;
        break;
      }
    if (k < 0) return true;  // cabe
    if (std::getenv("FILUME_FLOW_DEBUG"))
      std::fprintf(stderr, "passar p%d: bloco %d y0=%.1f lim=%.1f [%s]\n", page, body[(size_t)k], a->blocks[(size_t)body[(size_t)k]].box.y0, lim,
                   utf8(block_plain(*a, a->blocks[(size_t)body[(size_t)k]])).substr(0, 60).c_str());
    if (std::getenv("FILUME_FLOW_DEBUG"))
      for (size_t i = (size_t)k; i < body.size(); ++i) {
        auto& bb = a->blocks[(size_t)body[i]];
        std::string t = utf8(block_plain(*a, bb));
        std::fprintf(stderr, "   leva %d y0=%.1f y1=%.1f linhas=%zu ...%s\n", body[i], bb.box.y0, bb.box.y1, bb.lines.size(), t.substr(t.size() > 70 ? t.size() - 70 : 0).c_str());
      }
    // desenhos/imagens que passaram (não os filetes do rodapé): não sabemos levá-los
    auto is_deco = [&](const R& r) {
      for (auto& d : fp.deco)
        if (std::fabs(d.x0 - r.x0) < 1.0 && std::fabs(d.x1 - r.x1) < 1.0 && r.y0 < d.y1 + 1.0 && r.y1 > d.y0 - 1.0 &&
            (r.y1 - r.y0) < (d.y1 - d.y0) + 3.0)
          return true;
      return false;
    };
    std::set<int> own;  // sublinhados dos parágrafos que passam
    for (size_t i = (size_t)k; i < body.size(); ++i)
      for (int ri : a->blocks[(size_t)body[i]].rects) own.insert(a->rects[(size_t)ri].paint_op);
    for (auto& r : a->rects)
      if (is_deco(r.box)) own.erase(r.paint_op);
    for (auto& p : a->paths)
      if (!p.clip && p.box.y0 < lim && p.box.y1 > a->crop.y0 && p.box.y0 < fp.top && !is_deco(p.box) && !own.count(p.paint_op)) {
        why = "Uma imagem ou desenho no fim da página teria de passar para a seguinte; isso ainda não é feito.";
        return false;
      }
    for (auto& im : a->images)
      if (im.box.y0 < lim && im.box.y0 < fp.top && !is_deco(im.box)) {
        why = "Uma imagem no fim da página teria de passar para a seguinte; isso ainda não é feito.";
        return false;
      }
    Plan plan;
    std::set<NewFont*> used;
    std::vector<R> dirty;
    double prev_last = 0;
    for (size_t i = (size_t)k; i < body.size(); ++i) {
      // filete do rodapé encostado no texto que passou não é sublinhado
      Block b = a->blocks[(size_t)body[i]];
      {
        std::vector<int> keep;
        bool deco_ul = false;
        for (int ri : b.rects) {
          if (is_deco(a->rects[(size_t)ri].box)) deco_ul = true;
          else keep.push_back(ri);
        }
        if (deco_ul) {
          b.rects = keep;
          // só fica sublinhado o glifo com um traço de verdade logo abaixo dele
          std::set<int> ul;
          for (int gi : b.underlined) {
            auto& g = a->glyphs[(size_t)gi];
            double cx = g.x + g.adv / 2, sz = std::max(g.size, 1.0);
            for (int ri : keep) {
              const R& r = a->rects[(size_t)ri].box;
              if (cx >= r.x0 - 0.5 && cx <= r.x1 + 0.5 && r.y1 <= g.y + 0.15 * sz && r.y1 >= g.y - 0.45 * sz) {
                ul.insert(gi);
                break;
              }
            }
          }
          b.underlined.swap(ul);
        }
      }
      if (b.reason) {
        why = std::string("Um texto no fim da página não pode passar para a seguinte (") + b.reason + ").";
        return false;
      }
      if (b.cell >= 0) {
        why = "Uma tabela no fim da página teria de passar para a seguinte; isso ainda não é feito.";
        return false;
      }
      size_t n = b.lines.size(), j = 0;
      if (i == (size_t)k) {
        while (j < n && line_bottom(*a, b.lines[j]) >= lim) ++j;
        // linhas órfãs e viúvas: pelo menos 2 de cada lado
        if (j > 0 && n - j < 2 && n >= 4) j = n - 2;
        if (j < 2 || n - j < 2) j = 0;
        // parágrafo maior que a página: corta mesmo assim
        if (j == 0 && i == 0) {
          j = 0;
          while (j < n && line_bottom(*a, b.lines[j]) >= lim) ++j;
          if (j == 0) j = 1;
        }
      }
      remove_block(*a, b, plan);
      dirty.push_back(b.box);
      if (j > 0) {
        Block hb = sub_block(*a, b, 0, j);
        Spec sp;
        std::string err;
        parse_spec(own_spec(*a, hb), sp, err);
        Layout L;
        if (!do_layout(s, *a, page, hb, sp, L, err)) {
          why = err;
          return false;
        }
        used.insert(L.used.begin(), L.used.end());
        std::vector<int> hard;
        for (size_t q = 0; q + 1 < L.lines.size(); ++q)
          if (L.lines[q].hard) hard.push_back((int)q);
        std::string dict = block_dict(sp.align, sp.lh, sp.indent, hb.x0, hb.x1, hard);
        place(*a, hb, marker_content(*a, b) + L.content, dict, L.box.empty() ? hb.box : L.box, plan);
      }
      Block tb = sub_block(*a, b, j, n);
      FlowItem it;
      it.spec = spec_of(*a, tb, true);
      if (has_links(it.spec)) {
        why = "Um link no fim da página teria de passar para a seguinte; isso ainda não é feito.";
        return false;
      }
      it.cont = j > 0;
      it.x0 = b.x0, it.x1 = b.x1, it.size = b.size, it.pitch = b.pitch > 0 ? b.pitch : 1.2 * b.size;
      it.asc = a->lines[(size_t)tb.lines.front()].asc;
      it.first_y = a->lines[(size_t)tb.lines.front()].y;
      it.last_y = a->lines[(size_t)tb.lines.back()].y;
      it.adv = items.empty() && i == (size_t)k ? 0 : prev_last - it.first_y;
      it.align = b.align;
      it.indent = j > 0 ? 0 : b.indent;
      prev_last = it.last_y;
      items.push_back(it);
    }
    // anotações (comentários) que passaram: ficam onde estão
    QH pg = s.pages[(size_t)page];
    touch(page);
    Snap before = capture(pg, page, {});
    commit_plan(s, page, *a, plan, used);
    s.undo.push_back(before);
    ++steps;
    return true;
  }

  // Página nova depois de `after`, com o cabeçalho/rodapé de `tpl` e números +1.
  int new_page(int after, int tpl) {
    FlowPage fpt = info(tpl);
    auto a = analyze(s, tpl);
    QH src = s.pages[(size_t)tpl];
    QH np = s.q.makeIndirectObject(src.shallowCopy());
    for (const char* k : {"/Annots", "/StructParents", "/B", "/Thumb", "/PieceInfo", "/Metadata", "/AA"})
      if (np.hasKey(k)) np.removeKey(k);
    if (np.hasKey("/Parent")) np.removeKey("/Parent");
    QPDFPageDocumentHelper dh(s.q);
    if (after + 1 < (int)s.pages.size())
      dh.addPageAt(QPDFPageObjectHelper(np), true, QPDFPageObjectHelper(s.pages[(size_t)after + 1]));
    else
      dh.addPage(QPDFPageObjectHelper(np), false);
    s.pages = s.q.getAllPages();
    s.cache.clear();
    int page = after + 1;
    if (tpl > after) ++tpl;
    Snap sn;
    sn.kind = 1, sn.page = page;
    s.undo.push_back(sn);
    s.flow_events += "N\t" + std::to_string(page) + "\n";
    created.insert(s.pages[(size_t)page].getObjGen());
    // conteúdo: o da página modelo sem o corpo
    {
      auto na = analyze(s, page);
      Plan plan;
      for (auto& b : na->blocks)
        if (!is_hf(fpt, *na, b)) remove_block(*na, b, plan);
      auto keep = [&](const R& r) {
        for (auto& d : fpt.deco)
          if (std::fabs(d.x0 - r.x0) < 0.6 && std::fabs(d.y0 - r.y0) < 0.6 && std::fabs(d.x1 - r.x1) < 0.6 && std::fabs(d.y1 - r.y1) < 0.6)
            return true;
        // cabeçalho: acima do corpo
        return r.y0 > fpt.top + 0.5;
      };
      for (auto& p : na->paths)
        if (!p.clip && !keep(p.box)) plan.drop_ops.insert(p.paint_op);
      for (auto& im : na->images)
        if (!keep(im.box)) plan.shift_images[im.op] = std::nan("");
      commit_plan(s, page, *na, plan, {});
    }
    FlowPage nf = fpt;
    nf.continues = false;
    nf.head = false;  // o texto recebido continua a seção anterior
    pages[s.pages[(size_t)page].getObjGen()] = nf;
    shift_counters(page, 1, 0);
    return page;
  }

  // Números do cabeçalho/rodapé que contam páginas: o número da página
  // ("Página 7", "Pág. 7", "- 7 -", "7 de 20", "7/20") avança `dp` e o total
  // avança `dt`. Os outros números (seção, bloco, ano…) ficam.
  int shift_counters(int page, long long dp, long long dt, const FlowPage* like = nullptr) {
    if (dp == 0 && dt == 0) return 0;
    auto a = analyze(s, page);
    const FlowPage& fp = like ? *like : info(page);
    int changed = 0;
    for (size_t i = 0; i < a->blocks.size(); ++i) {
      auto& b = a->blocks[i];
      if (!is_hf(fp, *a, b) || b.reason) continue;
      std::u32string t = block_plain(*a, b);
      std::u32string nt = counters_shifted(t, dp, dt);
      if (nt == t) continue;
      std::string sp = own_spec(*a, b);
      Spec spec;
      std::string err;
      if (!parse_spec(sp, spec, err) || spec.runs.size() != 1) continue;
      size_t e1 = sp.find('\n');
      std::string out = sp.substr(0, e1 + 1);
      std::string rl = sp.substr(e1 + 1);
      if (!rl.empty() && rl.back() == '\n') rl.pop_back();
      auto f = split_tabs(rl);
      if (f.size() < 10) continue;
      f[8] = esc(utf8(nt));
      for (size_t q = 0; q < f.size(); ++q) out += (q ? "\t" : "") + f[q];
      out += "\n";
      bool ov = g_overflow_ok;
      g_overflow_ok = false;
      char* r = fl_edit_apply(e, page, (int32_t)i, out.c_str(), 1, nullptr, nullptr);
      g_overflow_ok = ov;
      if (r) {
        // áreas alteradas: para redesenhar e conferir ao salvar
        std::string rs(r);
        std::free(r);
        for (size_t p0 = 0; p0 < rs.size();) {
          size_t p1 = rs.find('\n', p0);
          if (p1 == std::string::npos) p1 = rs.size();
          if (rs.compare(p0, 2, "D\t") == 0) s.pending_dirty[page] += rs.substr(p0, p1 - p0) + "\n";
          p0 = p1 + 1;
        }
        ++steps;
        ++changed;
        s.flow_events += "P\t" + std::to_string(page) + "\n";
      }
      a = analyze(s, page);
    }
    return changed;
  }

  // Recebe os trechos no topo do corpo da página (o que ela tinha desce).
  bool receive(int page, std::vector<FlowItem>& items, bool merge_last, std::string& why) {
    FlowPage& fp = info(page);
    auto a = analyze(s, page);
    touch(page);
    int G = -1;
    for (size_t i = 0; i < a->blocks.size(); ++i)
      if (body_block(fp, *a, a->blocks[i]) && (G < 0 || a->blocks[i].box.y1 > a->blocks[(size_t)G].box.y1)) G = (int)i;
    bool merge = merge_last && G >= 0 && !a->blocks[(size_t)G].reason && a->blocks[(size_t)G].cell < 0;
    size_t nins = merge ? items.size() - 1 : items.size();
    if (std::getenv("FILUME_FLOW_DEBUG"))
      std::fprintf(stderr, "receber p%d: %zu trechos, juntar=%d (pedido %d), G=%d\n", page, items.size(), merge, merge_last, G);
    std::u32string gkey;
    if (G >= 0) gkey = block_plain(*a, a->blocks[(size_t)G]).substr(0, 40);
    if (nins > 0) {
      Plan plan;
      std::set<NewFont*> used;
      std::vector<R> dirty;
      double y = 0;
      if (G >= 0) {
        const Block& g = a->blocks[(size_t)G];
        y = g.box.y1 - items[0].asc;
      } else {
        y = fp.top - items[0].asc;
      }
      double last_y = y, last_pitch = items[0].pitch;
      R all;
      for (size_t i = 0; i < nins; ++i) {
        auto& it = items[i];
        if (i > 0) y = last_y - (it.adv > 0 ? it.adv : fp.para_adv);
        Block nb;
        nb.x0 = it.x0, nb.x1 = it.x1, nb.size = it.size, nb.pitch = it.pitch, nb.indent = it.indent, nb.align = it.align;
        nb.first_base = y;
        nb.box = R{it.x0, y - it.pitch, it.x1, y + it.asc};
        Spec sp;
        std::string err;
        if (!parse_spec(it.spec, sp, err)) {
          why = err;
          return false;
        }
        sp.rewrap = true;
        sp.indent = it.indent;
        import_fonts(s, page > 0 ? page - 1 : page, page, *a, sp);
        Layout L;
        if (!do_layout(s, *a, page, nb, sp, L, err)) {
          why = err;
          return false;
        }
        used.insert(L.used.begin(), L.used.end());
        std::vector<int> hard;
        for (size_t q = 0; q + 1 < L.lines.size(); ++q)
          if (L.lines[q].hard) hard.push_back((int)q);
        std::string dict = block_dict(sp.align, sp.lh, sp.indent, nb.x0, nb.x1, hard);
        place(*a, nb, L.content, dict, L.box.empty() ? nb.box : L.box, plan);
        if (!L.box.empty()) all.add(L.box.x0, L.box.y0), all.add(L.box.x1, L.box.y1);
        last_y = L.lines.empty() ? y : L.lines.back().y;
        last_pitch = it.pitch;
      }
      (void)last_pitch;
      if (G >= 0) {
        // o que a página tinha desce
        const Block& g = a->blocks[(size_t)G];
        double adv = merge ? items.back().adv : fp.para_adv;
        if (adv <= 0) adv = fp.para_adv;
        double newbase = last_y - adv;
        Grow gr;
        gr.delta = g.first_base - newbase;
        gr.cut = g.box.y1 + 0.5;
        gr.pitch = fp.pitch;
        gr.x0 = a->crop.x0, gr.x1 = a->crop.x1;
        std::vector<std::pair<int, double>> shifts, ashifts;
        std::vector<std::string> warns;
        std::string w2;
        g_flow_floor = fp.limit - 0.5;
        FixedScope fx(fp);
        bool okp = gr.delta <= 0.05 || plan_shift(*a, -1, gr, plan, shifts, ashifts, warns, dirty, w2);
        g_flow_floor = -1e18;
        if (!okp) {
          why = w2;
          return false;
        }
        for (auto& [k, sh] : shifts) {
          auto& o = a->blocks[(size_t)k];
          remove_block(*a, o, plan);
          R nbx = o.box;
          nbx.y0 -= sh, nbx.y1 -= sh;
          std::vector<int> oh;
          for (size_t i = 0; i < o.hard.size(); ++i)
            if (o.hard[i]) oh.push_back((int)i);
          std::string od = block_dict(o.align, o.size > 0 ? o.pitch / o.size : 1.2, o.indent, o.x0, o.x1, oh);
          if (o.nat > 0) od = od.substr(0, od.size() - 2) + "/Y0 " + num(o.nat - sh) + " >>";
          place(*a, o, shifted_content(*a, o, -sh), od, nbx, plan);
        }
        for (auto& [k, d] : ashifts) {
          auto an = a->annots[(size_t)k];
          R r = an.rect;
          r.y0 -= d, r.y1 -= d;
          an.obj.replaceKey("/Rect", rect_array(r));
          if (!an.quads.empty()) {
            std::vector<R> q = an.quads;
            for (auto& x : q) x.y0 -= d, x.y1 -= d;
            an.obj.replaceKey("/QuadPoints", quad_array(q));
          }
        }
      }
      QH pg = s.pages[(size_t)page];
      std::vector<QH> objs;
      for (auto& an : a->annots) objs.push_back(an.obj);
      Snap before = capture(pg, page, objs);
      commit_plan(s, page, *a, plan, used);
      s.undo.push_back(before);
      ++steps;
    }
    if (merge) {
      // o fim do parágrafo encontra a continuação dele nesta página
      a = analyze(s, page);
      int g2 = -1;
      for (size_t i = 0; i < a->blocks.size(); ++i)
        if (body_block(fp, *a, a->blocks[i]) && block_plain(*a, a->blocks[i]).substr(0, 40) == gkey) {
          g2 = (int)i;
          break;
        }
      if (g2 < 0) {
        why = "Não encontrei a continuação do parágrafo na página seguinte.";
        return false;
      }
      const Block& g = a->blocks[(size_t)g2];
      std::string gs = own_spec(*a, g, true);
      std::string ts = items.back().spec;
      Spec tsp;
      std::string err;
      parse_spec(ts, tsp, err);
      import_fonts(s, page > 0 ? page - 1 : page, page, *a, tsp);
      // junta: R do trecho + espaço + R do parágrafo
      std::string out = gs.substr(0, gs.find('\n') + 1);
      for (size_t i = 0; i < tsp.runs.size(); ++i) {
        auto& r = tsp.runs[i];
        std::u32string t = r.text;
        if (i + 1 == tsp.runs.size() && !t.empty() && t.back() != U'-' && t.back() != U' ') t += U' ';
        char b[160];
        std::snprintf(b, sizeof b, "\t%d\t%d\t%d\t%.2f\t%06X\t", r.bold ? 1 : 0, r.italic ? 1 : 0, r.underline ? 1 : 0, r.size,
                      (unsigned)r.rgb);
        out += "R\t" + esc(r.family) + b + esc(r.srcfont) + "\t" + esc(utf8(t)) + "\t-\n";
      }
      out += gs.substr(gs.find('\n') + 1);
      g_flow_floor = fp.limit - 0.5;
      FixedScope fx(fp);
      char* r = fl_edit_apply(e, page, (int32_t)g2, out.c_str(), 1, nullptr, nullptr);
      g_flow_floor = -1e18;
      if (!r) {
        why = fl_last_error() ? fl_last_error() : "Falha ao juntar o parágrafo.";
        return false;
      }
      std::free(r);
      ++steps;
    }
    return true;
  }
};

// Corre a cascata a partir da página editada. Devolve false (e `why`) se não deu.
bool flow_cascade(FlowCtx& fc, int page, std::string& why) {
  Session& s = fc.s;
  int p = page;
  for (int guard = 0; guard < 5000; ++guard) {
    std::vector<FlowItem> items;
    if (!fc.spill(p, items, why)) return false;
    fc.mark_dirty(p);
    if (items.empty()) return true;
    bool merge = fc.info(p).continues;
    int q = p + 1;
    // seção que abre página (título no topo depois de parágrafo terminado):
    // como a quebra de página do Word, o excesso vai para uma página nova
    // antes dela, e as seguintes ficam como estão
    bool brk = q < (int)s.pages.size() && fc.info(q).ok && fc.info(q).head && !merge;
    if (q >= (int)s.pages.size() || !fc.info(q).ok || brk) {
      q = fc.new_page(p, p);
      merge = false;
    }
    if (!fc.receive(q, items, merge, why)) return false;
    p = q;
  }
  why = "O texto passaria por páginas demais.";
  return false;
}

}  // namespace

extern "C" {
// Edição com fluxo: aplica o parágrafo deixando passar do fim da página e
// leva o excesso para as páginas seguintes.
char* flow_apply(FlEdit* e, int32_t page, int32_t block, const char* spec_text, uint8_t** pdf, size_t* pdf_len) {
  Session& s = e->s;
  FlowCtx fc(s, e);
  size_t n0 = s.undo.size();
  {
    // só o corpo passa de página: cabeçalho, rodapé, caixas e células são edições comuns
    auto a = analyze(s, page);
    FlowPage& fp = fc.info(page);
    bool body = fp.ok && block >= 0 && block < (int32_t)a->blocks.size() && body_block(fp, *a, a->blocks[(size_t)block]) &&
                a->blocks[(size_t)block].cell < 0;
    if (!body) return fl_edit_apply(e, page, block, spec_text, 1, pdf, pdf_len);
  }
  std::u32string old_text, new_text;
  {
    auto a = analyze(s, page);
    fc.info(page);
    if (block >= 0 && block < (int32_t)a->blocks.size()) old_text = block_plain(*a, a->blocks[(size_t)block]);
    new_text = spec_chars(spec_text);
    // páginas por onde a cascata pode passar: a estrutura original é lida antes
    for (int q = page + 1; q < std::min((int)s.pages.size(), page + 3); ++q) fc.info(q);
    fc.touch(page);
  }
  g_overflow_ok = true;
  g_flow_floor = fc.info(page).ok ? fc.info(page).limit - 0.5 : -1e18;
  char* out = nullptr;
  {
    FixedScope fx(fc.info(page));
    out = fl_edit_apply(e, page, block, spec_text, 1, nullptr, nullptr);
  }
  g_flow_floor = -1e18;
  if (!out) {
    g_overflow_ok = false;
    return nullptr;
  }
  std::string why;
  bool ok = true;
  try {
    ok = flow_cascade(fc, page, why);
  } catch (std::exception& ex) {
    ok = false;
    why = std::string("Falha ao passar o texto para a página seguinte: ") + ex.what();
  }
  // páginas novas no meio do documento: renumera as seguintes (e o total)
  if (ok && !fc.created.empty()) {
    try {
      FlowPage like = fc.info(page);
      bool totals = false;
      {
        auto a = analyze(s, page);
        for (auto& b : a->blocks)
          if (is_hf(like, *a, b)) {
            std::u32string t = block_plain(*a, b);
            totals = totals || counters_shifted(t, 0, 1) != t;
          }
      }
      long long nc = (long long)fc.created.size();
      long long seen = 0;
      for (int j = 0; j < (int)s.pages.size(); ++j) {
        bool cr = fc.created.count(s.pages[(size_t)j].getObjGen()) > 0;
        if (cr) ++seen;
        long long dp = cr ? 0 : seen;
        long long dt = totals ? nc : 0;
        if (dp == 0 && dt == 0) continue;
        fc.shift_counters(j, dp, dt, &like);
        if (!cr && dp != 0) fc.renumbered++;
      }
    } catch (std::exception& ex) {
      ok = false;
      why = std::string("Falha ao renumerar as páginas: ") + ex.what();
    }
  }
  g_overflow_ok = false;
  // conferência: o texto do corpo é o mesmo, a menos da edição
  if (ok && fc.steps > 0) {
    std::u32string bef, aft;
    for (auto& [k, t] : fc.before) bef += t;
    for (size_t p = 0; p < s.pages.size(); ++p) {
      auto k = s.pages[p].getObjGen();
      if (fc.before.count(k) || fc.created.count(k)) aft += fc.body_text((int)p);
    }
    std::u32string exp = sorted_chars(bef);
    // tira o texto antigo do parágrafo, põe o novo
    std::u32string oc = sorted_chars(old_text), nc = sorted_chars(new_text), tmp;
    std::set_difference(exp.begin(), exp.end(), oc.begin(), oc.end(), std::back_inserter(tmp));
    exp.clear();
    std::merge(tmp.begin(), tmp.end(), nc.begin(), nc.end(), std::back_inserter(exp));
    if (sorted_chars(aft) != exp && std::getenv("FILUME_FLOW_DEBUG")) {
      std::u32string got = sorted_chars(aft), extra, miss;
      std::set_difference(got.begin(), got.end(), exp.begin(), exp.end(), std::back_inserter(extra));
      std::set_difference(exp.begin(), exp.end(), got.begin(), got.end(), std::back_inserter(miss));
      std::fprintf(stderr, "fluxo: conferência: sobrando [%s] faltando [%s]\n", utf8(extra).c_str(), utf8(miss).c_str());
    }
    if (sorted_chars(aft) != exp) {
      ok = false;
      why = "A conferência do texto depois de passar para a página seguinte falhou; nada foi alterado.";
    }
  }
  if (!ok) {
    std::free(out);
    std::vector<Snap> trash;
    while (s.undo.size() > n0) swap_snap(s, s.undo, trash);
    s.flow_events.clear();
    for (auto it = s.pending_dirty.begin(); it != s.pending_dirty.end();) it = s.pending_dirty.erase(it);
    s.cache.clear();
    fl::set_error(why);
    return nullptr;
  }
  // um passo só de desfazer
  if (s.undo.size() > n0 + 1) {
    int g = s.next_group++;
    for (size_t i = n0; i < s.undo.size(); ++i) s.undo[i].group = g;
  }
  int created = (int)fc.created.size();
  if (fc.steps > 0) {
    std::string msg = created > 0 ? "O texto passou para a página seguinte; " + std::to_string(created) +
                                        (created == 1 ? " página nova foi criada." : " páginas novas foram criadas.")
                                  : "O texto passou para a página seguinte.";
    std::string o = out;
    std::free(out);
    o += "W\t" + esc(msg) + "\n";
    s.flow_events += "W\t" + esc(msg) + "\n";
    out = fl::dup_cstr(o);
  }
  if (pdf) *pdf = copy_bytes(build_page_pdf(s, page), pdf_len);
  return out;
}

int32_t fl_edit_set_flow(FlEdit* e, int32_t on) {
  if (!e) return 0;
  e->s.flow = on != 0;
  return 1;
}

int32_t fl_edit_flow_available(FlEdit* e) {
  if (!e) return 0;
  try {
    if (e->s.flow_doc < 0) {
      QH af = e->s.q.getRoot().getKey("/AcroForm");
      bool forms = af.isDictionary() && af.getKey("/Fields").isArray() && af.getKey("/Fields").getArrayNItems() > 0;
      e->s.flow_doc = !forms && flow_doc_ok(e->s) ? 1 : 0;  // formulários: fica como antes
    }
    return e->s.flow_doc;
  } catch (std::exception& ex) {
    if (std::getenv("FILUME_FLOW_DEBUG")) std::fprintf(stderr, "fluxo: %s\n", ex.what());
    return 0;
  }
}

char* fl_edit_take_flow(FlEdit* e) {
  if (!e) return nullptr;
  std::string o = e->s.flow_events;
  e->s.flow_events.clear();
  return fl::dup_cstr(o);
}

}  // extern "C"
