// Endireitar (deskew): detecta a inclinação das linhas de texto por perfil de
// projeção e gira a imagem por um ângulo livre, com interpolação bilinear.
#include <algorithm>
#include <cmath>
#include <vector>

#include "common.hpp"
#include "filume_core.h"
#include "image_internal.hpp"

namespace {

constexpr double kPi = 3.14159265358979323846;

struct Pt {
  float x, y;
};

// Limiar de Otsu sobre histograma de cinza.
int otsu(const std::vector<int>& hist, int total) {
  double sum = 0;
  for (int i = 0; i < 256; ++i) sum += (double)i * hist[i];
  double sum_b = 0, best = -1;
  int w_b = 0, thr = 128;
  for (int t = 0; t < 256; ++t) {
    w_b += hist[t];
    if (w_b == 0) continue;
    int w_f = total - w_b;
    if (w_f == 0) break;
    sum_b += (double)t * hist[t];
    double m_b = sum_b / w_b, m_f = (sum - sum_b) / w_f;
    double between = (double)w_b * w_f * (m_b - m_f) * (m_b - m_f);
    if (between > best) {
      best = between;
      thr = t;
    }
  }
  return thr;
}

// Energia do perfil de projeção para um ângulo (graus): linhas alinhadas
// concentram os pontos em poucas faixas e maximizam a soma dos quadrados.
double score(const std::vector<Pt>& pts, double deg, int span, std::vector<int>& bins) {
  double a = deg * kPi / 180.0;
  float s = (float)std::sin(a), c = (float)std::cos(a);
  std::fill(bins.begin(), bins.end(), 0);
  for (const Pt& p : pts) {
    int b = (int)(p.y * c - p.x * s) + span;
    if (b >= 0 && b < (int)bins.size()) bins[b]++;
  }
  double e = 0;
  for (int v : bins) e += (double)v * v;
  return e;
}

}  // namespace

extern "C" {

double fl_image_skew_angle(const FlImage* img) {
  if (!img || img->w < 16 || img->h < 16) return 0.0;
  // reduz para ~1400 px no maior lado (rápido e suficiente para texto)
  int step = std::max(1, std::max(img->w, img->h) / 1400);
  int sw = img->w / step, sh = img->h / step;
  std::vector<uint8_t> g((size_t)sw * sh);
  std::vector<int> hist(256, 0);
  for (int y = 0; y < sh; ++y)
    for (int x = 0; x < sw; ++x) {
      const uint8_t* p = &img->px[((size_t)(y * step) * img->w + (size_t)(x * step)) * 4];
      int v = (p[0] * 77 + p[1] * 150 + p[2] * 29) >> 8;
      if (p[3] < 128) v = 255;
      g[(size_t)y * sw + x] = (uint8_t)v;
      hist[v]++;
    }
  int thr = otsu(hist, sw * sh);
  // pontos de borda inferior de traços escuros (base das linhas de texto)
  std::vector<Pt> pts;
  pts.reserve(65536);
  int margin_x = sw / 40, margin_y = sh / 40;  // ignora bordas/sombras do scanner
  for (int y = margin_y; y < sh - 1 - margin_y; ++y)
    for (int x = margin_x; x < sw - margin_x; ++x) {
      bool dark = g[(size_t)y * sw + x] < thr;
      bool below_light = g[(size_t)(y + 1) * sw + x] >= thr;
      if (dark && below_light) pts.push_back({(float)(x - sw / 2), (float)(y - sh / 2)});
    }
  if (pts.size() < 150) return 0.0;
  // páginas quase todas escuras (fotos) não têm linhas confiáveis
  if (pts.size() > (size_t)sw * sh / 6) return 0.0;
  if (pts.size() > 120000) {
    std::vector<Pt> sub;
    size_t k = pts.size() / 120000 + 1;
    for (size_t i = 0; i < pts.size(); i += k) sub.push_back(pts[i]);
    pts.swap(sub);
  }
  int span = sw + sh;
  std::vector<int> bins((size_t)span * 2 + 2);
  double best_deg = 0, best = score(pts, 0, span, bins);
  double zero = best;
  for (double d = -15.0; d <= 15.0; d += 0.5) {
    double e = score(pts, d, span, bins);
    if (e > best) {
      best = e;
      best_deg = d;
    }
  }
  double c = best_deg;
  for (double d = c - 0.5; d <= c + 0.5; d += 0.05) {
    double e = score(pts, d, span, bins);
    if (e > best) {
      best = e;
      best_deg = d;
    }
  }
  // sem ganho claro: não mexe (evita girar páginas sem texto)
  if (best < zero * 1.03 || std::fabs(best_deg) < 0.08) return 0.0;
  return best_deg;
}

FlImage* fl_image_rotate_free(const FlImage* img, double degrees_cw, uint8_t fill) {
  if (!img) return nullptr;
  FlImage* out = fl::new_image(img->w, img->h);
  if (!out) return nullptr;
  double a = degrees_cw * kPi / 180.0;
  double s = std::sin(a), c = std::cos(a);
  double cx = (img->w - 1) / 2.0, cy = (img->h - 1) / 2.0;
  const int w = img->w, h = img->h;
  const uint8_t* src = img->px.data();
  uint8_t* dst = out->px.data();
  for (int y = 0; y < h; ++y) {
    double dy = y - cy;
    for (int x = 0; x < w; ++x) {
      double dx = x - cx;
      // inverso da rotação horária (coordenadas com y para baixo)
      double sx = cx + c * dx + s * dy;
      double sy = cy - s * dx + c * dy;
      uint8_t* d = dst + ((size_t)y * w + x) * 4;
      int x0 = (int)std::floor(sx), y0 = (int)std::floor(sy);
      if (x0 < -1 || y0 < -1 || x0 >= w || y0 >= h) {
        d[0] = d[1] = d[2] = fill;
        d[3] = 255;
        continue;
      }
      double fx = sx - x0, fy = sy - y0;
      double acc[4] = {0, 0, 0, 0};
      for (int k = 0; k < 4; ++k) {
        int xx = x0 + (k & 1), yy = y0 + (k >> 1);
        double wt = ((k & 1) ? fx : 1 - fx) * ((k >> 1) ? fy : 1 - fy);
        if (xx < 0 || yy < 0 || xx >= w || yy >= h) {
          acc[0] += wt * fill;
          acc[1] += wt * fill;
          acc[2] += wt * fill;
          acc[3] += wt * 255;
        } else {
          const uint8_t* p = src + ((size_t)yy * w + xx) * 4;
          for (int ch = 0; ch < 4; ++ch) acc[ch] += wt * p[ch];
        }
      }
      for (int ch = 0; ch < 4; ++ch) d[ch] = (uint8_t)std::clamp((int)(acc[ch] + 0.5), 0, 255);
    }
  }
  return out;
}

FlImage* fl_image_deskew(const FlImage* img, double* angle_out) {
  if (!img) return nullptr;
  double a = fl_image_skew_angle(img);
  if (angle_out) *angle_out = a;
  if (a == 0.0) return fl_image_clone(img);
  return fl_image_rotate_free(img, -a, 255);
}

}  // extern "C"
