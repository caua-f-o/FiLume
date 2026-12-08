// Comparação de PDFs — peças de baixo nível usadas pelo orquestrador (Rust):
//
//  * fl_pdf_page_fingerprints: impressão digital de cada página (qpdf) — hash do
//    conteúdo e de tudo o que ele usa (fontes, imagens, formulários, anotações).
//    Páginas com a mesma impressão digital são idênticas e nem são renderizadas;
//    é isso que mantém documentos de centenas de páginas rápidos.
//  * fl_diff_u64: diferença entre duas sequências (palavras do documento todo),
//    com âncoras "patience" (palavras únicas nos dois lados) e Myers nos trechos
//    restantes — resiste a texto que muda de página, parágrafos inseridos etc.
//  * fl_image_diff: diferença visual entre duas renderizações: alinhamento global
//    (digitalizações deslocadas), tolerância a anti-serrilhado e a deslocamentos
//    de 1–2 px, agrupamento em regiões e medidas para classificá-las (tinta só de
//    um lado, mudança de cor com a mesma forma, etc.).

#include <algorithm>
#include <array>
#include <cmath>
#include <cstdlib>
#include <cstring>
#include <map>
#include <memory>
#include <set>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

#include <qpdf/Buffer.hh>
#include <qpdf/QPDF.hh>
#include <qpdf/QPDFExc.hh>
#include <qpdf/QPDFObjectHandle.hh>

#include "common.hpp"
#include "filume_core.h"
#include "image_internal.hpp"

namespace {

using QH = QPDFObjectHandle;

// ------------------------------------------------------------- impressões digitais

inline uint64_t mix(uint64_t h, uint64_t v) {
  h ^= v + 0x9e3779b97f4a7c15ULL + (h << 6) + (h >> 2);
  h *= 0xff51afd7ed558ccdULL;
  return h ^ (h >> 33);
}

uint64_t hash_bytes(const unsigned char* p, size_t n, uint64_t seed = 0x51ed27e2a1b3c4d5ULL) {
  uint64_t h = seed ^ (n * 0x9e3779b97f4a7c15ULL);
  size_t i = 0;
  for (; i + 8 <= n; i += 8) {
    uint64_t w;
    std::memcpy(&w, p + i, 8);
    w *= 0x87c37b91114253d5ULL;
    w = (w << 31) | (w >> 33);
    h ^= w;
    h = ((h << 27) | (h >> 37)) * 5 + 0x52dce729;
  }
  uint64_t t = 0;
  for (size_t k = 0; i < n; ++i, ++k) t |= (uint64_t)p[i] << (8 * k);
  return mix(h, t);
}

uint64_t hash_str(const std::string& s) { return hash_bytes((const unsigned char*)s.data(), s.size()); }

struct Hasher {
  std::map<QPDFObjGen, uint64_t> memo;
  // chaves que não mudam a aparência (ou que apontam para fora da página)
  const std::set<std::string> skip = {"/Parent", "/P", "/Length", "/StructParent", "/StructParents", "/PieceInfo",
                                      "/LastModified", "/M", "/NM", "/Dest", "/A", "/AA", "/Popup", "/Thumb",
                                      "/Metadata", "/CreationDate", "/ModDate", "/Producer", "/IRT", "/B"};

  uint64_t obj(QH o, int depth = 0) {
    if (depth > 48) return 0x5eed;
    if (o.isIndirect()) {
      QPDFObjGen og = o.getObjGen();
      auto it = memo.find(og);
      if (it != memo.end()) return it->second;
      memo[og] = 0xc1c1e;  // ciclo: valor fixo enquanto calcula
      uint64_t h = direct(o, depth);
      memo[og] = h;
      return h;
    }
    return direct(o, depth);
  }

  uint64_t direct(QH o, int depth) {
    if (o.isStream()) {
      uint64_t h = mix(0x57, dict(o.getDict(), depth));
      try {
        auto b = o.getRawStreamData();
        h = mix(h, hash_bytes(b->getBuffer(), b->getSize()));
      } catch (...) {
        h = mix(h, 0xbad);
      }
      return h;
    }
    if (o.isDictionary()) return dict(o, depth);
    if (o.isArray()) {
      uint64_t h = 0xa11a7;
      for (auto& x : o.aitems()) h = mix(h, obj(x, depth + 1));
      return h;
    }
    if (o.isNull()) return 0x9011;
    return hash_str(o.unparse());
  }

  uint64_t dict(QH d, int depth) {
    uint64_t h = 0xd1c7;
    for (auto& k : d.getKeys()) {
      if (skip.count(k)) continue;
      h = mix(h, hash_str(k));
      h = mix(h, obj(d.getKey(k), depth + 1));
    }
    return h;
  }
};

// ------------------------------------------------------------- diferença de sequências

using Block = std::array<int32_t, 3>;  // (início em A, início em B, comprimento)

// Myers O((N+M)·D) com rastro; devolve false se D passar do limite.
bool myers(const uint64_t* a, int n, const uint64_t* b, int m, int a0, int b0, std::vector<Block>& out, int max_d) {
  const int max = n + m;
  const int lim = std::min(max, max_d);
  const int off = lim + 1;
  std::vector<int> v(2 * off + 1, 0);
  std::vector<std::vector<int>> trace;
  int found = -1;
  for (int d = 0; d <= lim; ++d) {
    trace.push_back(v);
    for (int k = -d; k <= d; k += 2) {
      int x;
      if (k == -d || (k != d && v[off + k - 1] < v[off + k + 1]))
        x = v[off + k + 1];
      else
        x = v[off + k - 1] + 1;
      int y = x - k;
      while (x < n && y < m && a[x] == b[y]) ++x, ++y;
      v[off + k] = x;
      if (x >= n && y >= m) {
        found = d;
        break;
      }
    }
    if (found >= 0) break;
  }
  if (found < 0) return false;
  // volta pelo rastro coletando as diagonais (trechos iguais)
  std::vector<Block> rev;
  int x = n, y = m;
  for (int d = found; d > 0; --d) {
    const std::vector<int>& pv = trace[d];
    int k = x - y;
    int pk = (k == -d || (k != d && pv[off + k - 1] < pv[off + k + 1])) ? k + 1 : k - 1;
    int px = pv[off + pk], py = px - pk;
    int sx = (pk == k + 1) ? px : px + 1;  // início da diagonal depois do passo
    int sy = sx - k;
    if (x > sx) rev.push_back({a0 + sx, b0 + sy, x - sx});
    x = px, y = py;
  }
  if (x > 0) rev.push_back({a0, b0, x});
  for (auto it = rev.rbegin(); it != rev.rend(); ++it) out.push_back(*it);
  return true;
}

void diff_rec(const uint64_t* A, const uint64_t* B, int a0, int a1, int b0, int b1, std::vector<Block>& out, int depth) {
  // prefixo e sufixo comuns
  int p = 0;
  while (a0 + p < a1 && b0 + p < b1 && A[a0 + p] == B[b0 + p]) ++p;
  if (p) out.push_back({a0, b0, p});
  a0 += p, b0 += p;
  int s = 0;
  while (a1 - s > a0 && b1 - s > b0 && A[a1 - s - 1] == B[b1 - s - 1]) ++s;
  a1 -= s, b1 -= s;
  Block suffix{a1, b1, s};
  if (a0 < a1 && b0 < b1) {
    // âncoras: palavras que aparecem exatamente uma vez em cada lado
    struct C {
      int ca = 0, cb = 0, pa = 0, pb = 0;
    };
    std::unordered_map<uint64_t, C> cnt;
    cnt.reserve((size_t)(a1 - a0 + b1 - b0));
    for (int i = a0; i < a1; ++i) {
      auto& c = cnt[A[i]];
      ++c.ca, c.pa = i;
    }
    for (int j = b0; j < b1; ++j) {
      auto it = cnt.find(B[j]);
      if (it != cnt.end()) ++it->second.cb, it->second.pb = j;
    }
    std::vector<std::pair<int, int>> uniq;
    for (int i = a0; i < a1; ++i) {
      auto& c = cnt[A[i]];
      if (c.ca == 1 && c.cb == 1) uniq.push_back({i, c.pb});
    }
    if (uniq.empty()) {
      // sem palavras únicas: usa as de menor frequência que aparecem o mesmo
      // número de vezes nos dois lados (k-ésima ocorrência com k-ésima)
      int best = 1 << 30;
      for (auto& [h, c] : cnt)
        if (c.ca == c.cb && c.ca > 0 && c.ca < best) best = c.ca;
      if (best <= 8) {
        std::unordered_map<uint64_t, std::vector<int>> occ_b;
        for (int j = b0; j < b1; ++j) {
          auto it = cnt.find(B[j]);
          if (it != cnt.end() && it->second.ca == best && it->second.cb == best) occ_b[B[j]].push_back(j);
        }
        std::unordered_map<uint64_t, int> seen;
        for (int i = a0; i < a1; ++i) {
          auto it = occ_b.find(A[i]);
          if (it == occ_b.end()) continue;
          int k = seen[A[i]]++;
          uniq.push_back({i, it->second[k]});
        }
      }
    }
    bool done = false;
    if (!uniq.empty() && depth < 200) {
      // maior subsequência crescente em B (patience sorting)
      std::vector<int> tails, tails_idx, prev(uniq.size(), -1);
      for (size_t i = 0; i < uniq.size(); ++i) {
        int v = uniq[i].second;
        auto it = std::lower_bound(tails.begin(), tails.end(), v);
        size_t pos = (size_t)(it - tails.begin());
        if (it == tails.end())
          tails.push_back(v), tails_idx.push_back((int)i);
        else
          *it = v, tails_idx[pos] = (int)i;
        prev[i] = pos > 0 ? tails_idx[pos - 1] : -1;
      }
      std::vector<std::pair<int, int>> anchors;
      for (int i = tails_idx.empty() ? -1 : tails_idx.back(); i >= 0; i = prev[i]) anchors.push_back(uniq[i]);
      std::reverse(anchors.begin(), anchors.end());
      if (!anchors.empty()) {
        int pa = a0, pb = b0;
        for (auto& [ia, ib] : anchors) {
          if (ia < pa || ib < pb) continue;  // já coberta pela extensão da âncora anterior
          diff_rec(A, B, pa, ia, pb, ib, out, depth + 1);
          // estende a âncora enquanto for igual
          int len = 1;
          while (ia + len < a1 && ib + len < b1 && A[ia + len] == B[ib + len]) {
            // não atravessa a próxima âncora
            ++len;
          }
          if (!out.empty() && out.back()[0] + out.back()[2] == ia && out.back()[1] + out.back()[2] == ib)
            out.back()[2] += len;
          else
            out.push_back({ia, ib, len});
          pa = ia + len, pb = ib + len;
          if (pa > a1 || pb > b1) break;
        }
        // a extensão pode ter engolido âncoras seguintes: o resto continua do fim
        if (pa <= a1 && pb <= b1) diff_rec(A, B, pa, a1, pb, b1, out, depth + 1);
        done = true;
      }
    }
    if (!done) {
      std::vector<Block> tmp;
      if (myers(A + a0, a1 - a0, B + b0, b1 - b0, a0, b0, tmp, 2000)) out.insert(out.end(), tmp.begin(), tmp.end());
      // senão: trecho todo trocado (sem blocos iguais)
    }
  }
  if (s) out.push_back(suffix);
}

// ------------------------------------------------------------- diferença visual

struct Gray {
  int w = 0, h = 0;
  std::vector<uint8_t> y;
  uint8_t at(int x, int yy) const { return y[(size_t)yy * w + x]; }
};

Gray to_gray(const FlImage* im) {
  Gray g;
  g.w = im->w, g.h = im->h;
  g.y.resize((size_t)g.w * g.h);
  const uint8_t* p = im->px.data();
  for (size_t i = 0; i < g.y.size(); ++i, p += 4) g.y[i] = (uint8_t)((p[0] * 77 + p[1] * 150 + p[2] * 29) >> 8);
  return g;
}

Gray downsample(const Gray& g, int f) {
  Gray o;
  o.w = std::max(1, g.w / f), o.h = std::max(1, g.h / f);
  o.y.resize((size_t)o.w * o.h);
  for (int y = 0; y < o.h; ++y)
    for (int x = 0; x < o.w; ++x) {
      int s = 0;
      for (int j = 0; j < f; ++j)
        for (int i = 0; i < f; ++i) s += g.at(std::min(g.w - 1, x * f + i), std::min(g.h - 1, y * f + j));
      o.y[(size_t)y * o.w + x] = (uint8_t)(s / (f * f));
    }
  return o;
}

// custo médio de |A - B deslocado| nas áreas com tinta
double shift_cost(const Gray& a, const Gray& b, int dx, int dy, int step) {
  long long sum = 0, n = 0;
  for (int y = 0; y < a.h; y += step) {
    int by = y + dy;
    if (by < 0 || by >= b.h) continue;
    for (int x = 0; x < a.w; x += step) {
      int bx = x + dx;
      if (bx < 0 || bx >= b.w) continue;
      int va = a.at(x, y), vb = b.at(bx, by);
      if (va > 235 && vb > 235) continue;
      sum += std::abs(va - vb);
      ++n;
    }
  }
  return n ? (double)sum / n : 0.0;
}

void estimate_shift(const Gray& a, const Gray& b, int max_shift, int ix, int iy, int& dx, int& dy) {
  dx = ix, dy = iy;
  if (max_shift <= 0) return;
  const int f = 4;
  Gray sa = downsample(a, f), sb = downsample(b, f);
  int r = std::max(1, max_shift / f);
  int ox = ix / f, oy = iy / f;  // procura em torno do deslocamento inicial
  double base = shift_cost(sa, sb, ox, oy, 1), best = base;
  int bx = ox, by = oy;
  for (int y = oy - r; y <= oy + r; ++y)
    for (int x = ox - r; x <= ox + r; ++x) {
      double c = shift_cost(sa, sb, x, y, 1);
      if (c < best - 1e-9) best = c, bx = x, by = y;
    }
  // refina em resolução cheia
  int cx = bx * f, cy = by * f;
  double full0 = shift_cost(a, b, ix, iy, 2), fb = shift_cost(a, b, cx, cy, 2);
  int rx = cx, ry = cy;
  for (int y = cy - f; y <= cy + f; ++y)
    for (int x = cx - f; x <= cx + f; ++x) {
      double c = shift_cost(a, b, x, y, 2);
      if (c < fb - 1e-9) fb = c, rx = x, ry = y;
    }
  // só aceita se o deslocamento explicar boa parte da diferença
  if (fb < full0 * 0.75) dx = rx, dy = ry;
}

struct IgnoreMask {
  int w, h;
  std::vector<uint8_t> m;
  int pad = 2;
  // retângulos normalizados numa imagem sw×sh, deslocados por (ox, oy) para o quadro de A
  void add(const float* r, int count, int sw, int sh, int ox, int oy) {
    for (int i = 0; i < count; ++i) {
      const float* q = r + i * 4;
      int x0 = std::max(0, (int)std::floor(q[0] * sw) - pad - ox), x1 = std::min(w - 1, (int)std::ceil(q[2] * sw) + pad - ox);
      int y0 = std::max(0, (int)std::floor(q[1] * sh) - pad - oy), y1 = std::min(h - 1, (int)std::ceil(q[3] * sh) + pad - oy);
      for (int y = y0; y <= y1; ++y)
        if (x1 >= x0) std::memset(&m[(size_t)y * w + x0], 1, (size_t)(x1 - x0 + 1));
    }
  }
};

// Suavização (caixa separável, duas passadas ~ gaussiana) de uma cópia RGBA.
FlImage* blurred(const FlImage* im, int r) {
  auto* o = new FlImage(*im);
  if (r <= 0) return o;
  const int w = im->w, h = im->h;
  std::vector<uint8_t> tmp(o->px.size());
  for (int pass = 0; pass < 2; ++pass) {
    for (int y = 0; y < h; ++y)  // horizontal: o -> tmp
      for (int c = 0; c < 3; ++c) {
        int acc = 0, n = 0;
        for (int x = -r; x <= r; ++x)
          if (x >= 0 && x < w) acc += o->px[((size_t)y * w + x) * 4 + c], ++n;
        for (int x = 0; x < w; ++x) {
          tmp[((size_t)y * w + x) * 4 + c] = (uint8_t)(acc / std::max(1, n));
          int xo = x - r, xi = x + r + 1;
          if (xo >= 0) acc -= o->px[((size_t)y * w + xo) * 4 + c], --n;
          if (xi < w) acc += o->px[((size_t)y * w + xi) * 4 + c], ++n;
        }
      }
    for (int x = 0; x < w; ++x)  // vertical: tmp -> o
      for (int c = 0; c < 3; ++c) {
        int acc = 0, n = 0;
        for (int y = -r; y <= r; ++y)
          if (y >= 0 && y < h) acc += tmp[((size_t)y * w + x) * 4 + c], ++n;
        for (int y = 0; y < h; ++y) {
          o->px[((size_t)y * w + x) * 4 + c] = (uint8_t)(acc / std::max(1, n));
          int yo = y - r, yi = y + r + 1;
          if (yo >= 0) acc -= tmp[((size_t)yo * w + x) * 4 + c], --n;
          if (yi < h) acc += tmp[((size_t)yi * w + x) * 4 + c], ++n;
        }
      }
  }
  return o;
}

}  // namespace

extern "C" {

int32_t fl_pdf_page_fingerprints(const char* path, const char* password, uint64_t* out, int32_t max) {
  fl::clear_error();
  try {
    QPDF q;
    q.setSuppressWarnings(true);
    q.processFile(path, password && *password ? password : nullptr);
    fl::sanitize_page_tree(q);
    q.pushInheritedAttributesToPage();
    auto pages = q.getAllPages();
    Hasher h;
    int n = 0;
    for (auto& p : pages) {
      if (n >= max) break;
      uint64_t v = 0xfa9e;
      for (const char* k : {"/MediaBox", "/CropBox", "/Rotate", "/UserUnit", "/Resources", "/Contents", "/Annots", "/Group"}) {
        v = mix(v, hash_str(k));
        v = mix(v, h.obj(p.getKey(k)));
      }
      out[n++] = v;
    }
    return (int32_t)pages.size();
  } catch (QPDFExc& x) {
    fl::set_error(x.getErrorCode() == qpdf_e_password ? "senha" : "Não foi possível ler o PDF (" + x.getMessageDetail() + ")");
  } catch (std::exception& x) {
    fl::set_error(std::string("Falha ao ler o PDF (") + x.what() + ")");
  }
  return -1;
}

int32_t* fl_diff_u64(const uint64_t* a, int32_t na, const uint64_t* b, int32_t nb, int32_t* nblocks) {
  std::vector<Block> out;
  out.reserve(256);
  diff_rec(a, b, 0, na, 0, nb, out, 0);
  // junta blocos contíguos
  std::vector<Block> merged;
  for (auto& bl : out) {
    if (bl[2] <= 0) continue;
    if (!merged.empty() && merged.back()[0] + merged.back()[2] == bl[0] && merged.back()[1] + merged.back()[2] == bl[1])
      merged.back()[2] += bl[2];
    else
      merged.push_back(bl);
  }
  auto* r = static_cast<int32_t*>(std::malloc(sizeof(int32_t) * 3 * std::max<size_t>(merged.size(), 1)));
  for (size_t i = 0; i < merged.size(); ++i) r[i * 3] = merged[i][0], r[i * 3 + 1] = merged[i][1], r[i * 3 + 2] = merged[i][2];
  if (nblocks) *nblocks = (int32_t)merged.size();
  return r;
}

FlDiffRegion* fl_image_diff(const FlImage* A0, const FlImage* B0, const FlVisualDiffOptions* o, int32_t* count, int32_t* shift) {
  if (count) *count = 0;
  if (shift) shift[0] = shift[1] = 0;
  if (!A0 || !B0 || !o) return nullptr;
  std::unique_ptr<FlImage> blur_a, blur_b;
  const FlImage* A = A0;
  const FlImage* B = B0;
  if (o->blur > 0) {
    blur_a.reset(blurred(A0, o->blur));
    blur_b.reset(blurred(B0, o->blur));
    A = blur_a.get(), B = blur_b.get();
  }
  const int W = std::min(A->w, B->w), H = std::min(A->h, B->h);
  if (W <= 0 || H <= 0) return nullptr;
  Gray ga = to_gray(A), gb = to_gray(B);
  int dx = 0, dy = 0;
  estimate_shift(ga, gb, o->max_shift, o->init_dx, o->init_dy, dx, dy);
  if (shift) shift[0] = dx, shift[1] = dy;
  const int tol = std::max(1, o->tolerance);
  const int r = std::clamp(o->radius, 0, 4);
  IgnoreMask ign{W, H, std::vector<uint8_t>((size_t)W * H, 0)};
  ign.pad = 3 + W / 600;  // sobras de serifa/suavização além da caixa do glifo
  if (o->ignore_a) ign.add(o->ignore_a, o->ignore_a_count, A->w, A->h, 0, 0);
  if (o->ignore_b) ign.add(o->ignore_b, o->ignore_b_count, B->w, B->h, dx, dy);  // B -> coordenadas de A

  auto pa = [&](int x, int y) { return &A->px[((size_t)y * A->w + x) * 4]; };
  auto pb = [&](int x, int y) { return &B->px[((size_t)y * B->w + x) * 4]; };
  auto dist = [](const uint8_t* p, const uint8_t* q) {
    return std::max({std::abs(p[0] - q[0]), std::abs(p[1] - q[1]), std::abs(p[2] - q[2])});
  };
  // deslocamento local por bloco: cada bloco escolhe o melhor deslocamento
  // dentro de ±r (absorve desalinhamento de digitalização e suavização), mas o
  // bloco inteiro se move junto, então troca de palavras não "some".
  const int BS = 8;
  const int bw = (W + BS - 1) / BS, bh = (H + BS - 1) / BS;
  std::vector<int8_t> bsx((size_t)bw * bh, 0), bsy((size_t)bw * bh, 0);
  unsigned nt = std::max(1u, std::min(8u, std::thread::hardware_concurrency()));
  auto par = [&](int n, auto fn) {
    std::vector<std::thread> th;
    int chunk = (n + (int)nt - 1) / (int)nt;
    for (unsigned t = 0; t < nt; ++t) {
      int a0 = (int)t * chunk, a1 = std::min(n, a0 + chunk);
      if (a0 < a1) th.emplace_back(fn, a0, a1);
    }
    for (auto& t : th) t.join();
  };
  if (r > 0) {
    par(bh, [&](int r0, int r1) {
      for (int by0 = r0; by0 < r1; ++by0)
        for (int bx0 = 0; bx0 < bw; ++bx0) {
          int x0 = bx0 * BS, y0 = by0 * BS, x1 = std::min(W, x0 + BS), y1 = std::min(H, y0 + BS);
          bool ink = false;
          for (int y = y0; y < y1 && !ink; ++y)
            for (int x = x0; x < x1; ++x)
              if (ga.at(x, y) < 235) {
                ink = true;
                break;
              }
          if (!ink) continue;
          long best = -1;
          int sx = 0, sy = 0;
          for (int j = -r; j <= r; ++j)
            for (int i = -r; i <= r; ++i) {
              long sad = 0;
              for (int y = y0; y < y1; ++y) {
                int Y = std::clamp(y + dy + j, 0, B->h - 1);
                for (int x = x0; x < x1; ++x) {
                  int X = std::clamp(x + dx + i, 0, B->w - 1);
                  sad += std::abs((int)ga.at(x, y) - (int)gb.at(X, Y));
                }
              }
              if (i || j) sad += sad / 16 + 1;  // empate: prefere não deslocar
              if (best < 0 || sad < best) best = sad, sx = i, sy = j;
            }
          bsx[(size_t)by0 * bw + bx0] = (int8_t)sx;
          bsy[(size_t)by0 * bw + bx0] = (int8_t)sy;
        }
    });
  }
  // máscara de diferença (linhas em paralelo)
  const int pr = o->blur > 0 ? 0 : std::min(r, 1);  // folga por pixel só em renderização digital (bordas)
  std::vector<uint8_t> diff((size_t)W * H, 0);
  auto near_in = [&](const uint8_t* p, const FlImage* I, int x, int y) {
    for (int j = -pr; j <= pr; ++j)
      for (int i = -pr; i <= pr; ++i) {
        int X = x + i, Y = y + j;
        if (X < 0 || Y < 0 || X >= I->w || Y >= I->h) continue;
        if (dist(p, &I->px[((size_t)Y * I->w + X) * 4]) <= tol) return true;
      }
    return false;
  };
  par(H, [&](int y0, int y1) {
    for (int y = y0; y < y1; ++y) {
      for (int x = 0; x < W; ++x) {
        if (ign.m[(size_t)y * W + x]) continue;
        size_t bi = (size_t)(y / BS) * bw + x / BS;
        int bx = x + dx + bsx[bi], by = y + dy + bsy[bi];
        const uint8_t* p = pa(x, y);
        bool in_b = bx >= 0 && by >= 0 && bx < B->w && by < B->h;
        if (!in_b) {
          if (p[0] < 235 || p[1] < 235 || p[2] < 235) diff[(size_t)y * W + x] = 2;
          continue;
        }
        const uint8_t* q = pb(bx, by);
        if (dist(p, q) <= tol) continue;
        if (!near_in(p, B, bx, by) || !near_in(q, A, x, y)) {
          // classe: 1 = tinta nos dois (cor/forma mudou), 2 = só em A, 3 = só em B
          bool ia = p[0] < 235 || p[1] < 235 || p[2] < 235, ib = q[0] < 235 || q[1] < 235 || q[2] < 235;
          diff[(size_t)y * W + x] = (ia && ib) ? 1 : ia ? 2 : 3;
        }
      }
    }
  });

  // células com diferença; pixels soltos (ruído) não contam
  const int cell = std::max(2, o->cell);
  const int cw = (W + cell - 1) / cell, ch = (H + cell - 1) / cell;
  std::vector<int> cnt((size_t)cw * ch * 3, 0);  // por classe
  const size_t NC = (size_t)cw * ch;
  for (int y = 0; y < H; ++y)
    for (int x = 0; x < W; ++x)
      if (uint8_t d = diff[(size_t)y * W + x]) ++cnt[(d - 1) * NC + (size_t)(y / cell) * cw + x / cell];
  // componentes conexos por classe, unindo células a até `gap` de distância
  const int gap = std::max(0, o->merge_gap);
  std::vector<FlDiffRegion> regs;
  std::vector<int> stack;
  for (int cls = 0; cls < 3; ++cls) {
    const int* cc = &cnt[cls * NC];
    std::vector<int> lab(NC, -1);
    for (int cy = 0; cy < ch; ++cy)
      for (int cx = 0; cx < cw; ++cx) {
        size_t id = (size_t)cy * cw + cx;
        if (cc[id] < 2 || lab[id] >= 0) continue;
        int x0 = cx, x1 = cx, y0 = cy, y1 = cy, pix = 0;
        stack.assign(1, (int)id);
        lab[id] = 1;
        while (!stack.empty()) {
          int c = stack.back();
          stack.pop_back();
          int ux = c % cw, uy = c / cw;
          x0 = std::min(x0, ux), x1 = std::max(x1, ux), y0 = std::min(y0, uy), y1 = std::max(y1, uy);
          pix += cc[(size_t)c];
          for (int j = -1 - gap; j <= 1 + gap; ++j)
            for (int i = -1 - gap; i <= 1 + gap; ++i) {
              int vx = ux + i, vy = uy + j;
              if (vx < 0 || vy < 0 || vx >= cw || vy >= ch) continue;
              size_t v = (size_t)vy * cw + vx;
              if (cc[v] >= 2 && lab[v] < 0) lab[v] = 1, stack.push_back((int)v);
            }
        }
        if (pix < std::max(1, o->min_pixels)) continue;
        FlDiffRegion g{};
        g.x0 = (float)(x0 * cell), g.y0 = (float)(y0 * cell);
        g.x1 = (float)std::min(W, (x1 + 1) * cell), g.y1 = (float)std::min(H, (y1 + 1) * cell);
        g.pixels = pix;
        g.cls = cls + 1;
        regs.push_back(g);
      }
  }

  // medidas de cada região (para classificar)
  for (auto& g : regs) {
    int X0 = (int)g.x0, X1 = (int)g.x1, Y0 = (int)g.y0, Y1 = (int)g.y1;
    long long n = 0, ink_a = 0, ink_b = 0, both = 0, nd = 0;
    double dl = 0, dc = 0, dsum = 0;
    // correlação dos gradientes (mesma forma?)
    double sab = 0, saa = 0, sbb = 0;
    for (int y = Y0; y < Y1; ++y)
      for (int x = X0; x < X1; ++x) {
        int bx = x + dx, by = y + dy;
        if (bx < 1 || by < 1 || bx >= B->w - 1 || by >= B->h - 1 || x < 1 || y < 1 || x >= A->w - 1 || y >= A->h - 1) continue;
        ++n;
        int ya = ga.at(x, y), yb = gb.at(bx, by);
        bool ia = ya < 200, ib = yb < 200;
        ink_a += ia, ink_b += ib, both += ia && ib;
        if (diff[(size_t)y * W + x]) {
          const uint8_t* p = pa(x, y);
          const uint8_t* q = pb(bx, by);
          ++nd;
          dsum += dist(p, q);
          dl += std::abs(ya - yb);
          // croma (Cb, Cr aproximados)
          int cba = p[2] - ya, cra = p[0] - ya, cbb = q[2] - yb, crb = q[0] - yb;
          dc += (std::abs(cba - cbb) + std::abs(cra - crb)) / 2.0;
        }
        double gxa = ga.at(x + 1, y) - ga.at(x - 1, y), gya = ga.at(x, y + 1) - ga.at(x, y - 1);
        double gxb = gb.at(bx + 1, by) - gb.at(bx - 1, by), gyb = gb.at(bx, by + 1) - gb.at(bx, by - 1);
        double ma = std::sqrt(gxa * gxa + gya * gya), mb = std::sqrt(gxb * gxb + gyb * gyb);
        sab += ma * mb, saa += ma * ma, sbb += mb * mb;
      }
    g.ink_a = n ? (float)ink_a / n : 0;
    g.ink_b = n ? (float)ink_b / n : 0;
    g.ink_both = n ? (float)both / n : 0;
    g.delta = nd ? (float)(dsum / nd) : 0;
    g.lum = nd ? (float)(dl / nd) : 0;
    g.chroma = nd ? (float)(dc / nd) : 0;
    g.structure = (saa > 1 && sbb > 1) ? (float)(sab / std::sqrt(saa * sbb)) : (saa <= 1 && sbb <= 1 ? 1.f : 0.f);
    // conteúdo apenas deslocado? (refluxo do layout) procura deslocamento
    // vertical e depois horizontal que faça A coincidir com B
    g.move_dx = g.move_dy = 0;
    g.move_match = 0;
    if (g.ink_a > 0.003 || g.ink_b > 0.003) {
      const int S = std::max(4, std::min(o->max_shift * 6, 120));
      auto ink = [](int v) { return v <= 235; };
      auto score = [&](int sx, int sy) {
        long long n = 0, ok = 0;
        int step = 1;
        auto gB = [&](int x, int y) { return (x < 0 || y < 0 || x >= B->w || y >= B->h) ? 255 : (int)gb.at(x, y); };
        auto gA = [&](int x, int y) { return (x < 0 || y < 0 || x >= A->w || y >= A->h) ? 255 : (int)ga.at(x, y); };
        for (int y = Y0; y < Y1; y += step)
          for (int x = X0; x < X1; x += step) {
            int d = diff[(size_t)y * W + x];
            if (d != g.cls) continue;  // só os pixels que diferem nesta região
            int ya = gA(x, y), yb = gB(x + dx, y + dy);
            if (d != 3 && ink(ya)) {  // o que havia em A está em B deslocado?
              ++n;
              ok += std::abs(ya - gB(x + dx + sx, y + dy + sy)) <= tol;
            }
            if (d != 2 && ink(yb)) {  // o que há em B vem de A deslocado?
              ++n;
              ok += std::abs(yb - gA(x - sx, y - sy)) <= tol;
            }
          }
        return n ? (double)ok / n : 0.0;
      };
      double best = score(0, 0);
      int bsx = 0, bsy = 0;
      for (int sy = -S; sy <= S; ++sy) {
        if (!sy) continue;
        double v = score(0, sy);
        if (v > best) best = v, bsx = 0, bsy = sy;
      }
      for (int sx = -S; sx <= S; ++sx) {
        if (!sx) continue;
        double v = score(sx, bsy);
        if (v > best) best = v, bsx = sx;
      }
      g.move_dx = bsx, g.move_dy = bsy;
      g.move_match = (float)best;
    }
    g.x0 /= W, g.x1 /= W, g.y0 /= H, g.y1 /= H;
  }
  std::sort(regs.begin(), regs.end(), [](const FlDiffRegion& a, const FlDiffRegion& b) {
    return a.y0 != b.y0 ? a.y0 < b.y0 : a.x0 < b.x0;
  });
  auto* out = static_cast<FlDiffRegion*>(std::malloc(sizeof(FlDiffRegion) * std::max<size_t>(regs.size(), 1)));
  if (!regs.empty()) std::memcpy(out, regs.data(), sizeof(FlDiffRegion) * regs.size());
  if (count) *count = (int32_t)regs.size();
  return out;
}

// Miniatura em tons de cinza (assinatura visual para alinhar páginas sem texto).
int fl_image_signature(const FlImage* im, uint8_t* out, int32_t side) {
  if (!im || side <= 0 || im->w <= 0 || im->h <= 0) return 0;
  for (int y = 0; y < side; ++y)
    for (int x = 0; x < side; ++x) {
      int x0 = x * im->w / side, x1 = std::max(x0 + 1, (x + 1) * im->w / side);
      int y0 = y * im->h / side, y1 = std::max(y0 + 1, (y + 1) * im->h / side);
      long long s = 0, n = 0;
      for (int yy = y0; yy < y1; yy += 2)
        for (int xx = x0; xx < x1; xx += 2) {
          const uint8_t* p = &im->px[((size_t)yy * im->w + xx) * 4];
          s += (p[0] * 77 + p[1] * 150 + p[2] * 29) >> 8;
          ++n;
        }
      out[y * side + x] = (uint8_t)(n ? s / n : 255);
    }
  return 1;
}

}  // extern "C"
