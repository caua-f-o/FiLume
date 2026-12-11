// Remoção de fundo com IA.
//
//  * máscara automática: BiRefNet (lite) no Motor de IA, entrada 1024×1024
//    normalizada como no treino (ImageNet);
//  * refino na resolução da foto: filtro guiado pelas cores (He et al.), com
//    os coeficientes calculados numa resolução de trabalho (até kWork pixels
//    no lado maior) e aplicados pixel a pixel na foto inteira ("fast guided
//    filter"). Só muda onde a máscara está em transição — o miolo do assunto
//    e o fundo claro ficam como o modelo disse;
//  * cor de borda: "blur fusion" (Forte & Pitié, 2021) estima a cor do
//    assunto sem o fundo misturado nos pixels semitransparentes.
#include <algorithm>
#include <cmath>
#include <cstring>
#include <functional>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include "ai.hpp"
#include "common.hpp"
#include "filume_core.h"

namespace {

using fl::ai::E;

constexpr int kNet = 1024;   // entrada do modelo
constexpr int kWork = 1600;  // lado maior da resolução de trabalho do refino

// ------------------------------------------------------------ reamostragem
// Filtro triangular separável com suporte proporcional à redução (como o
// Resize bilinear "antialias" do PIL/torchvision usado no treino).
struct Axis {
  std::vector<int> start, count, off;
  std::vector<float> w;
};

Axis make_axis(int src, int dst) {
  Axis a;
  double f = (double)dst / src;
  double support = f < 1 ? 1.0 / f : 1.0;
  for (int t = 0; t < dst; ++t) {
    double c = (t + 0.5) / f;
    int lo = std::max(0, (int)std::floor(c - support)), hi = std::min(src, (int)std::ceil(c + support));
    a.start.push_back(lo);
    a.off.push_back((int)a.w.size());
    double sum = 0;
    for (int i = lo; i < hi; ++i) {
      double k = 1.0 - std::fabs(i + 0.5 - c) / support;
      if (k < 0) k = 0;
      a.w.push_back((float)k);
      sum += k;
    }
    int n = hi - lo;
    if (sum <= 0) {  // só acontece nas pontas
      int i = std::clamp((int)c, 0, src - 1);
      a.w.resize(a.off.back());
      a.start.back() = i;
      a.w.push_back(1.f);
      n = 1;
    } else {
      for (int i = 0; i < n; ++i) a.w[a.off.back() + i] = (float)(a.w[a.off.back() + i] / sum);
    }
    a.count.push_back(n);
  }
  return a;
}

// row(y, float* line): preenche a linha y da fonte (sw × ch, intercalado).
// out(y, const float* line): recebe a linha y do destino (dw × ch).
template <class Row, class Out>
void resample(int sw, int sh, int ch, int dw, int dh, Row row, Out out) {
  Axis ax = make_axis(sw, dw), ay = make_axis(sh, dh);
  std::vector<float> tmp((size_t)dw * sh * ch), line((size_t)sw * ch), res((size_t)dw * ch);
  for (int y = 0; y < sh; ++y) {
    row(y, line.data());
    float* d = &tmp[(size_t)y * dw * ch];
    for (int x = 0; x < dw; ++x) {
      const float* wt = &ax.w[ax.off[x]];
      for (int c = 0; c < ch; ++c) {
        float s = 0;
        for (int k = 0; k < ax.count[x]; ++k) s += wt[k] * line[(size_t)(ax.start[x] + k) * ch + c];
        d[(size_t)x * ch + c] = s;
      }
    }
  }
  for (int y = 0; y < dh; ++y) {
    std::fill(res.begin(), res.end(), 0.f);
    const float* wt = &ay.w[ay.off[y]];
    for (int k = 0; k < ay.count[y]; ++k) {
      const float* s = &tmp[(size_t)(ay.start[y] + k) * dw * ch];
      float wk = wt[k];
      for (size_t i = 0; i < res.size(); ++i) res[i] += wk * s[i];
    }
    out(y, res.data());
  }
}

// ------------------------------------------------------------ filtros
// Média numa janela (2r+1)² (cortada nas bordas), num plano w×h.
void box(const float* src, float* dst, int w, int h, int r) {
  std::vector<double> acc((size_t)w + 1);
  std::vector<float> tmp((size_t)w * h);
  for (int y = 0; y < h; ++y) {
    const float* s = src + (size_t)y * w;
    acc[0] = 0;
    for (int x = 0; x < w; ++x) acc[x + 1] = acc[x] + s[x];
    for (int x = 0; x < w; ++x) {
      int a = std::max(0, x - r), b = std::min(w, x + r + 1);
      tmp[(size_t)y * w + x] = (float)((acc[b] - acc[a]) / (b - a));
    }
  }
  std::vector<double> col((size_t)(h + 1) * w, 0.0);
  for (int y = 0; y < h; ++y)
    for (int x = 0; x < w; ++x) col[(size_t)(y + 1) * w + x] = col[(size_t)y * w + x] + tmp[(size_t)y * w + x];
  for (int y = 0; y < h; ++y) {
    int a = std::max(0, y - r), b = std::min(h, y + r + 1);
    for (int x = 0; x < w; ++x) dst[(size_t)y * w + x] = (float)((col[(size_t)b * w + x] - col[(size_t)a * w + x]) / (b - a));
  }
}

struct Plane {
  int w = 0, h = 0;
  std::vector<float> v;
  Plane() = default;
  Plane(int w_, int h_) : w(w_), h(h_), v((size_t)w_ * h_) {}
  float* data() { return v.data(); }
  const float* data() const { return v.data(); }
  float& operator[](size_t i) { return v[i]; }
  float operator[](size_t i) const { return v[i]; }
};

Plane boxed(const Plane& p, int r) {
  Plane o(p.w, p.h);
  box(p.data(), o.data(), p.w, p.h, r);
  return o;
}

// Amostragem bilinear de mapas de baixa resolução na resolução da foto.
struct Lerp {
  std::vector<int> i0, i1;
  std::vector<float> t;
  Lerp(int full, int low, int origin = 0, int count = -1) {
    if (count < 0) count = full;
    for (int x = 0; x < count; ++x) {
      double u = (origin + x + 0.5) * low / full - 0.5;
      int a = (int)std::floor(u);
      float f = (float)(u - a);
      i0.push_back(std::clamp(a, 0, low - 1));
      i1.push_back(std::clamp(a + 1, 0, low - 1));
      t.push_back(f);
    }
  }
};

void parallel_rows(int h, const std::function<void(int, int)>& fn) {
  int n = (int)std::max(1u, std::min(16u, std::thread::hardware_concurrency()));
  if (h < 64) n = 1;
  std::vector<std::thread> th;
  for (int i = 0; i < n; ++i) {
    int a = (int)((int64_t)h * i / n), b = (int)((int64_t)h * (i + 1) / n);
    if (i == n - 1)
      fn(a, b);
    else
      th.emplace_back(fn, a, b);
  }
  for (auto& t : th) t.join();
}

// Região de trabalho reduzida: cor (3 planos 0..1) e máscara.
struct Work {
  int x, y, w, h;  // retângulo na foto
  int lw, lh;      // resolução de trabalho
  Plane I[3], p;
};

Work make_work(const uint8_t* rgba, int W, const uint8_t* alpha, int x, int y, int w, int h) {
  Work k;
  k.x = x, k.y = y, k.w = w, k.h = h;
  double f = std::min(1.0, (double)kWork / std::max(w, h));
  k.lw = std::max(1, (int)std::lround(w * f)), k.lh = std::max(1, (int)std::lround(h * f));
  for (auto& pl : k.I) pl = Plane(k.lw, k.lh);
  k.p = Plane(k.lw, k.lh);
  resample(
      w, h, 4, k.lw, k.lh,
      [&](int yy, float* line) {
        const uint8_t* s = rgba + ((size_t)(y + yy) * W + x) * 4;
        const uint8_t* a = alpha + (size_t)(y + yy) * W + x;
        for (int i = 0; i < w; ++i) {
          for (int c = 0; c < 3; ++c) line[i * 4 + c] = s[i * 4 + c] * (1.f / 255.f);
          line[i * 4 + 3] = a[i] * (1.f / 255.f);
        }
      },
      [&](int yy, const float* line) {
        for (int i = 0; i < k.lw; ++i) {
          size_t o = (size_t)yy * k.lw + i;
          for (int c = 0; c < 3; ++c) k.I[c][o] = line[i * 4 + c];
          k.p[o] = line[i * 4 + 3];
        }
      });
  return k;
}

// Filtro guiado colorido + confiança; aplica na foto dentro do retângulo.
// strength: 0..1. sel (opcional, w×h): onde aplicar.
void guided_apply(const uint8_t* rgba, int W, uint8_t* alpha, Work& k, int r, float strength, const uint8_t* sel) {
  const int lw = k.lw, lh = k.lh;
  const size_t n = (size_t)lw * lh;
  const float eps = 1e-4f;
  Plane mI[3], mp = boxed(k.p, r);
  for (int c = 0; c < 3; ++c) mI[c] = boxed(k.I[c], r);
  Plane prod(lw, lh), cov[3], var[6];
  for (int c = 0; c < 3; ++c) {
    for (size_t i = 0; i < n; ++i) prod[i] = k.I[c][i] * k.p[i];
    cov[c] = boxed(prod, r);
    for (size_t i = 0; i < n; ++i) cov[c][i] -= mI[c][i] * mp[i];
  }
  const int pairs[6][2] = {{0, 0}, {0, 1}, {0, 2}, {1, 1}, {1, 2}, {2, 2}};
  for (int q = 0; q < 6; ++q) {
    int a = pairs[q][0], b = pairs[q][1];
    for (size_t i = 0; i < n; ++i) prod[i] = k.I[a][i] * k.I[b][i];
    var[q] = boxed(prod, r);
    for (size_t i = 0; i < n; ++i) var[q][i] -= mI[a][i] * mI[b][i];
  }
  Plane A[3], B(lw, lh);
  for (auto& pl : A) pl = Plane(lw, lh);
  for (size_t i = 0; i < n; ++i) {
    double rr = var[0][i] + eps, rg = var[1][i], rb = var[2][i], gg = var[3][i] + eps, gb = var[4][i], bb = var[5][i] + eps;
    // inversa da matriz simétrica 3×3
    double i00 = gg * bb - gb * gb, i01 = gb * rb - rg * bb, i02 = rg * gb - gg * rb;
    double i11 = rr * bb - rb * rb, i12 = rb * rg - rr * gb, i22 = rr * gg - rg * rg;
    double det = rr * i00 + rg * i01 + rb * i02;
    double c0 = cov[0][i], c1 = cov[1][i], c2 = cov[2][i];
    double a0 = (i00 * c0 + i01 * c1 + i02 * c2) / det;
    double a1 = (i01 * c0 + i11 * c1 + i12 * c2) / det;
    double a2 = (i02 * c0 + i12 * c1 + i22 * c2) / det;
    A[0][i] = (float)a0, A[1][i] = (float)a1, A[2][i] = (float)a2;
    B[i] = (float)(mp[i] - a0 * mI[0][i] - a1 * mI[1][i] - a2 * mI[2][i]);
  }
  for (auto& pl : A) pl = boxed(pl, r);
  B = boxed(B, r);
  // confiança: onde a máscara é lisa (miolo ou fundo), fica como está
  Plane p2(lw, lh), conf(lw, lh);
  for (size_t i = 0; i < n; ++i) p2[i] = k.p[i] * k.p[i];
  int r2 = r * 2;
  Plane m1 = boxed(k.p, r2), m2 = boxed(p2, r2);
  for (size_t i = 0; i < n; ++i) {
    float sd = std::sqrt(std::max(0.f, m2[i] - m1[i] * m1[i]));
    conf[i] = std::clamp(sd * 6.f, 0.f, 1.f) * strength;
  }
  Lerp lx(k.w, lw), ly(k.h, lh);
  parallel_rows(k.h, [&](int y0, int y1) {
    for (int yy = y0; yy < y1; ++yy) {
      size_t r0 = (size_t)ly.i0[yy] * lw, r1 = (size_t)ly.i1[yy] * lw;
      float ty = ly.t[yy];
      const uint8_t* s = rgba + ((size_t)(k.y + yy) * W + k.x) * 4;
      uint8_t* d = alpha + (size_t)(k.y + yy) * W + k.x;
      const uint8_t* sl = sel ? sel + (size_t)yy * k.w : nullptr;
      for (int xx = 0; xx < k.w; ++xx) {
        if (sl && !sl[xx]) continue;
        size_t c0 = lx.i0[xx], c1 = lx.i1[xx];
        float tx = lx.t[xx];
        auto at = [&](const Plane& pl) {
          float top = pl[r0 + c0] + (pl[r0 + c1] - pl[r0 + c0]) * tx;
          float bot = pl[r1 + c0] + (pl[r1 + c1] - pl[r1 + c0]) * tx;
          return top + (bot - top) * ty;
        };
        float wc = at(conf);
        if (wc <= 0.002f) continue;
        float q = at(A[0]) * s[xx * 4] * (1.f / 255.f) + at(A[1]) * s[xx * 4 + 1] * (1.f / 255.f) +
                  at(A[2]) * s[xx * 4 + 2] * (1.f / 255.f) + at(B);
        q = std::clamp(q, 0.f, 1.f) * 255.f;
        if (sl) wc *= sl[xx] * (1.f / 255.f);
        float v = d[xx] + (q - d[xx]) * wc;
        d[xx] = (uint8_t)std::clamp((int)std::lround(v), 0, 255);
      }
    }
  });
}

// Cor dos pixels "conhecidos" (peso > 0) espalhada para os outros: cada
// pixel recebe a média dos conhecidos mais próximos (pirâmide push-pull).
void fill_known(const Plane I[3], const Plane& wgt, Plane out[3]) {
  struct Level {
    int w, h;
    std::vector<float> c;  // r,g,b,peso
  };
  std::vector<Level> L;
  const int w = wgt.w, h = wgt.h;
  L.push_back({w, h, std::vector<float>((size_t)w * h * 4)});
  for (size_t i = 0; i < (size_t)w * h; ++i) {
    float k = wgt[i];
    for (int c = 0; c < 3; ++c) L[0].c[i * 4 + c] = I[c][i] * k;
    L[0].c[i * 4 + 3] = k;
  }
  while (L.back().w > 1 || L.back().h > 1) {
    const Level& p = L.back();
    Level q{(p.w + 1) / 2, (p.h + 1) / 2, {}};
    q.c.assign((size_t)q.w * q.h * 4, 0.f);
    for (int y = 0; y < p.h; ++y)
      for (int x = 0; x < p.w; ++x) {
        const float* a = &p.c[((size_t)y * p.w + x) * 4];
        float* d = &q.c[((size_t)(y / 2) * q.w + x / 2) * 4];
        for (int c = 0; c < 4; ++c) d[c] += a[c];
      }
    L.push_back(std::move(q));
  }
  for (int l = (int)L.size() - 2; l >= 0; --l) {
    Level& p = L[l];
    const Level& q = L[l + 1];
    for (int y = 0; y < p.h; ++y)
      for (int x = 0; x < p.w; ++x) {
        float* d = &p.c[((size_t)y * p.w + x) * 4];
        if (d[3] > 0) {
          for (int c = 0; c < 3; ++c) d[c] /= d[3];
          d[3] = 1.f;
          continue;
        }
        const float* a = &q.c[((size_t)(y / 2) * q.w + x / 2) * 4];
        if (a[3] <= 0) continue;
        for (int c = 0; c < 3; ++c) d[c] = a[c] / a[3];
        d[3] = 1.f;
      }
  }
  for (int c = 0; c < 3; ++c) out[c] = Plane(w, h);
  for (size_t i = 0; i < (size_t)w * h; ++i)
    for (int c = 0; c < 3; ++c) out[c][i] = L[0].c[i * 4 + c];
}

// "Refinar borda" com o pincel: a área pintada vira "desconhecida"; a cor do
// assunto e a do fundo vêm dos pixels conhecidos mais próximos (fora do
// traço) e o alfa é a posição da cor do pixel entre as duas. Recupera fios
// de cabelo e bordas que a máscara cobria (ou cortava) inteiras.
bool matte_unknown(const uint8_t* rgba, int W, uint8_t* alpha, const Work& k, const uint8_t* sel) {
  const int lw = k.lw, lh = k.lh;
  Plane s(lw, lh);
  resample(
      k.w, k.h, 1, lw, lh,
      [&](int yy, float* line) {
        const uint8_t* a = sel + (size_t)yy * k.w;
        for (int i = 0; i < k.w; ++i) line[i] = a[i] * (1.f / 255.f);
      },
      [&](int yy, const float* line) {
        for (int i = 0; i < lw; ++i) s[(size_t)yy * lw + i] = line[i];
      });
  Plane wf(lw, lh), wb(lw, lh);
  double nf = 0, nb = 0;
  for (size_t i = 0; i < (size_t)lw * lh; ++i) {
    bool known = s[i] < 0.02f;
    wf[i] = known && k.p[i] >= 0.9f ? 1.f : 0.f;
    wb[i] = known && k.p[i] <= 0.1f ? 1.f : 0.f;
    nf += wf[i], nb += wb[i];
  }
  if (nf < 1 || nb < 1) return false;
  Plane F[3], B[3];
  fill_known(k.I, wf, F);
  fill_known(k.I, wb, B);
  Lerp lx(k.w, lw), ly(k.h, lh);
  parallel_rows(k.h, [&](int y0, int y1) {
    for (int yy = y0; yy < y1; ++yy) {
      size_t r0 = (size_t)ly.i0[yy] * lw, r1 = (size_t)ly.i1[yy] * lw;
      float ty = ly.t[yy];
      const uint8_t* src = rgba + ((size_t)(k.y + yy) * W + k.x) * 4;
      uint8_t* d = alpha + (size_t)(k.y + yy) * W + k.x;
      const uint8_t* sl = sel + (size_t)yy * k.w;
      for (int xx = 0; xx < k.w; ++xx) {
        if (!sl[xx]) continue;
        size_t c0 = lx.i0[xx], c1 = lx.i1[xx];
        float tx = lx.t[xx];
        auto at = [&](const Plane& pl) {
          float top = pl[r0 + c0] + (pl[r0 + c1] - pl[r0 + c0]) * tx;
          float bot = pl[r1 + c0] + (pl[r1 + c1] - pl[r1 + c0]) * tx;
          return top + (bot - top) * ty;
        };
        float num = 0, den = 0;
        for (int c = 0; c < 3; ++c) {
          float f = at(F[c]), b = at(B[c]), I = src[xx * 4 + c] * (1.f / 255.f);
          num += (I - b) * (f - b);
          den += (f - b) * (f - b);
        }
        // cores do assunto e do fundo parecidas demais: não dá para separar
        float trust = std::clamp(den / 0.03f, 0.f, 1.f) * sl[xx] * (1.f / 255.f);
        if (trust <= 0) continue;
        float a = std::clamp(num / std::max(den, 1e-6f), 0.f, 1.f) * 255.f;
        float v = d[xx] + (a - d[xx]) * trust;
        d[xx] = (uint8_t)std::clamp((int)std::lround(v), 0, 255);
      }
    }
  });
  return true;
}

// ------------------------------------------------------------ modelo
struct Cached {
  void* h = nullptr;
  std::string key;
} g_model;

void drop_model() {
  if (g_model.h) E.close(g_model.h);
  g_model = Cached{};
}

void* model_for(const FlMatteOptions& o, int gpu, int threads) {
  std::string key = std::string(o.param) + "|" + o.bin + "|" + std::to_string(gpu) + "|" + std::to_string(threads);
  if (g_model.h && g_model.key == key) return g_model.h;
  drop_model();
  g_model.h = E.open(o.param, o.bin, nullptr, 0.f, gpu, threads);
  if (g_model.h) g_model.key = key;
  return g_model.h;
}

}  // namespace

int fl_matte_available(void) { return fl::ai::load(2) ? 1 : 0; }

void fl_matte_release(void) {
  if (fl::ai::dir().empty()) return;
  std::lock_guard<std::mutex> lk(fl::ai::run_lock);
  drop_model();
}

int fl_matte_predict(const uint8_t* rgba, int32_t w, int32_t h, const FlMatteOptions* o, uint8_t* alpha,
                     char* device, int32_t device_len) {
  if (!rgba || !o || !alpha || !o->param || !o->bin || w <= 0 || h <= 0) {
    fl::set_error("parâmetros inválidos");
    return -1;
  }
  if (!fl::ai::load(2)) {
    fl::set_error(fl::ai::why());
    return -3;
  }
  // entrada do modelo: 1024×1024 esticada, normalizada (ImageNet), planar
  std::vector<float> in((size_t)kNet * kNet * 3), out((size_t)kNet * kNet);
  const float mean[3] = {0.485f, 0.456f, 0.406f}, sd[3] = {0.229f, 0.224f, 0.225f};
  const size_t plane = (size_t)kNet * kNet;
  resample(
      w, h, 3, kNet, kNet,
      [&](int y, float* line) {
        const uint8_t* s = rgba + (size_t)y * w * 4;
        for (int x = 0; x < w; ++x)
          for (int c = 0; c < 3; ++c) line[x * 3 + c] = s[x * 4 + c] * (1.f / 255.f);
      },
      [&](int y, const float* line) {
        for (int x = 0; x < kNet; ++x)
          for (int c = 0; c < 3; ++c) in[c * plane + (size_t)y * kNet + x] = (line[x * 3 + c] - mean[c]) / sd[c];
      });

  int rc = -1;
  int gpu = -1, threads = o->threads > 0 ? o->threads : 0;
  std::vector<fl::ai::Device> ds;
  {
    std::lock_guard<std::mutex> lk(fl::ai::run_lock);
    if (o->gpu == -2) E.gpu_disable();
    ds = fl::ai::devices();
    gpu = o->gpu == -2 ? -1 : o->gpu >= 0 ? o->gpu : fl::ai::pick_gpu(ds);
    if (gpu >= (int)ds.size()) gpu = fl::ai::pick_gpu(ds);
    for (;;) {
      void* model = model_for(*o, gpu, threads);
      if (model) rc = E.run_ex(model, in.data(), kNet, kNet, 3, out.data(), kNet, kNet, 1);
      if (model && rc == 0) break;
      if (gpu < 0) break;
      drop_model();  // placa recusou ou faltou memória: CPU
      gpu = -1;
    }
    if (rc != 0) {
      fl::set_error(rc == -2 ? "memória insuficiente para o recorte"
                             : "não foi possível rodar o modelo de recorte (" + fl::file_name_of(o->param) + ")");
      return rc == -2 ? -2 : -1;
    }
  }
  if (device && device_len > 0) {
    std::string dev = fl::ai::device_name(gpu, ds, threads);
    fl::copy_str(device, device_len, dev);
  }

  // máscara na resolução da foto
  resample(
      kNet, kNet, 1, w, h,
      [&](int y, float* line) {
        for (int x = 0; x < kNet; ++x) line[x] = std::clamp(out[(size_t)y * kNet + x], 0.f, 1.f);
      },
      [&](int y, const float* line) {
        uint8_t* d = alpha + (size_t)y * w;
        for (int x = 0; x < w; ++x) d[x] = (uint8_t)std::clamp((int)std::lround(line[x] * 255.f), 0, 255);
      });

  // refino das bordas guiado pela foto (só quando a foto é maior que o modelo)
  int L = std::max(w, h);
  if (L > kNet * 3 / 4) {
    Work k = make_work(rgba, w, alpha, 0, 0, w, h);
    double f = (double)k.lw / w;
    int r = std::max(2, (int)std::lround(std::max(3.0, 2.5 * L / kNet) * f));
    guided_apply(rgba, w, alpha, k, r, 1.f, nullptr);
  }
  return 0;
}

int fl_matte_refine(const uint8_t* rgba, int32_t w, int32_t h, uint8_t* alpha, int32_t x, int32_t y, int32_t rw,
                    int32_t rh, int32_t radius, float strength, const uint8_t* sel) {
  if (!rgba || !alpha || w <= 0 || h <= 0) {
    fl::set_error("parâmetros inválidos");
    return -1;
  }
  // margem para o filtro enxergar os dois lados da borda (com o pincel, também
  // as cores conhecidas do assunto e do fundo em volta do traço)
  int m = sel ? std::max(24, radius * 4) : std::max(4, radius * 3);
  int x0 = std::max(0, x - m), y0 = std::max(0, y - m);
  int x1 = std::min(w, x + rw + m), y1 = std::min(h, y + rh + m);
  if (x1 <= x0 || y1 <= y0) return 0;
  std::vector<uint8_t> big;
  const uint8_t* s = nullptr;
  if (sel) {
    big.assign((size_t)(x1 - x0) * (y1 - y0), 0);
    for (int yy = 0; yy < rh; ++yy) {
      int Y = y + yy - y0;
      if (y + yy < 0 || y + yy >= h) continue;
      for (int xx = 0; xx < rw; ++xx) {
        int X = x + xx - x0;
        if (x + xx < 0 || x + xx >= w) continue;
        big[(size_t)Y * (x1 - x0) + X] = sel[(size_t)yy * rw + xx];
      }
    }
    s = big.data();
  } else {
    // sem seleção: só o retângulo pedido muda
    big.assign((size_t)(x1 - x0) * (y1 - y0), 0);
    for (int Y = std::max(0, y) - y0; Y < std::min(h, y + rh) - y0; ++Y)
      for (int X = std::max(0, x) - x0; X < std::min(w, x + rw) - x0; ++X) big[(size_t)Y * (x1 - x0) + X] = 255;
    s = big.data();
  }
  Work k = make_work(rgba, w, alpha, x0, y0, x1 - x0, y1 - y0);
  double f = (double)k.lw / k.w;
  int r = std::max(1, (int)std::lround(std::max(1, radius) * f));
  if (sel && matte_unknown(rgba, w, alpha, k, s)) {
    // depois do matting, um filtro guiado curto limpa o ruído da textura
    Work k2 = make_work(rgba, w, alpha, x0, y0, x1 - x0, y1 - y0);
    guided_apply(rgba, w, alpha, k2, std::max(1, r / 4), std::clamp(strength, 0.f, 1.f), s);
    return 0;
  }
  guided_apply(rgba, w, alpha, k, r, std::clamp(strength, 0.f, 1.f), s);
  return 0;
}

int fl_matte_foreground(const uint8_t* rgba, int32_t w, int32_t h, const uint8_t* alpha, uint8_t* out) {
  if (!rgba || !alpha || !out || w <= 0 || h <= 0) {
    fl::set_error("parâmetros inválidos");
    return -1;
  }
  Work k = make_work(rgba, w, alpha, 0, 0, w, h);
  const int lw = k.lw, lh = k.lh;
  const size_t n = (size_t)lw * lh;
  const int L = std::max(lw, lh);
  // duas passagens: raio grande (cor média de cada lado) e pequeno (detalhe)
  const int radii[2] = {std::max(2, (int)std::lround(L * 0.06)), std::max(1, L / 250)};
  Plane F[3], Bk[3], Fh[3], Bh[3];
  for (int c = 0; c < 3; ++c) F[c] = k.I[c], Bk[c] = k.I[c];
  Plane a1(lw, lh), tmp(lw, lh);
  for (size_t i = 0; i < n; ++i) a1[i] = 1.f - k.p[i];
  for (int pass = 0; pass < 2; ++pass) {
    int r = radii[pass];
    Plane ba = boxed(k.p, r), bb = boxed(a1, r);
    for (int c = 0; c < 3; ++c) {
      for (size_t i = 0; i < n; ++i) tmp[i] = F[c][i] * k.p[i];
      Fh[c] = boxed(tmp, r);
      for (size_t i = 0; i < n; ++i) tmp[i] = Bk[c][i] * a1[i];
      Bh[c] = boxed(tmp, r);
      for (size_t i = 0; i < n; ++i) {
        Fh[c][i] = (Fh[c][i] + 1e-5f * k.I[c][i]) / (ba[i] + 1e-5f);
        Bh[c][i] = (Bh[c][i] + 1e-5f * k.I[c][i]) / (bb[i] + 1e-5f);
      }
    }
    if (pass == 1) break;
    for (int c = 0; c < 3; ++c)
      for (size_t i = 0; i < n; ++i) {
        float a = k.p[i], I = k.I[c][i];
        float res = I - a * Fh[c][i] - (1 - a) * Bh[c][i];
        F[c][i] = std::clamp(Fh[c][i] + a * res, 0.f, 1.f);
        Bk[c][i] = std::clamp(Bh[c][i] + (1 - a) * res, 0.f, 1.f);
      }
  }
  // na foto: F = F̂ + α(I − αF̂ − (1−α)B̂), com F̂ e B̂ ampliados
  Lerp lx(w, lw), ly(h, lh);
  parallel_rows(h, [&](int y0, int y1) {
    for (int y = y0; y < y1; ++y) {
      size_t r0 = (size_t)ly.i0[y] * lw, r1 = (size_t)ly.i1[y] * lw;
      float ty = ly.t[y];
      const uint8_t* s = rgba + (size_t)y * w * 4;
      const uint8_t* al = alpha + (size_t)y * w;
      uint8_t* d = out + (size_t)y * w * 4;
      for (int x = 0; x < w; ++x) {
        uint8_t A8 = al[x];
        d[x * 4 + 3] = A8;
        if (A8 == 255 || A8 == 0) {
          std::memcpy(d + x * 4, s + x * 4, 3);
          continue;
        }
        size_t c0 = lx.i0[x], c1 = lx.i1[x];
        float tx = lx.t[x];
        auto at = [&](const Plane& pl) {
          float top = pl[r0 + c0] + (pl[r0 + c1] - pl[r0 + c0]) * tx;
          float bot = pl[r1 + c0] + (pl[r1 + c1] - pl[r1 + c0]) * tx;
          return top + (bot - top) * ty;
        };
        float a = A8 * (1.f / 255.f);
        for (int c = 0; c < 3; ++c) {
          float I = s[x * 4 + c] * (1.f / 255.f), fh = at(Fh[c]), bh = at(Bh[c]);
          float v = fh + a * (I - a * fh - (1 - a) * bh);
          d[x * 4 + c] = (uint8_t)std::clamp((int)std::lround(v * 255.f), 0, 255);
        }
      }
    }
  });
  return 0;
}
