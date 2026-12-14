// Restauração de rostos com IA (módulo opcional engine-faces).
//
//  1. detecção: RetinaFace MobileNet0.25 (facexlib / biubug6, MIT) numa cópia
//     da foto reduzida a 1024 px no lado maior; caixa e 5 pontos (olhos,
//     nariz, cantos da boca) de cada rosto;
//  2. alinhamento: semelhança (escala, giro, deslocamento) por mínimos
//     quadrados dos 5 pontos ao gabarito FFHQ 512×512 usado no treino;
//  3. restauração: GFPGAN v1.4 (TencentARC, Apache-2.0), arquitetura "clean"
//     sem as extensões CUDA da NVIDIA, no Motor de IA (ncnn);
//  4. volta à foto: transformação inversa, mistura com máscara elíptica de
//     borda suave e a intensidade escolhida. O alfa da foto não muda.
//
// Mesmo fluxo do GFPGANer (facexlib FaceRestoreHelper), sem o modelo de
// segmentação do rosto: a máscara elíptica cobre o rosto e o começo do cabelo.
#include <algorithm>
#include <cmath>
#include <cstring>
#include <mutex>
#include <string>
#include <vector>

#include "ai.hpp"
#include "common.hpp"
#include "filume_core.h"

namespace {

using fl::ai::E;

constexpr int kDet = 1024;  // entrada do detector
constexpr int kFace = 512;  // entrada/saída do restaurador
constexpr float kConf = 0.8f, kNms = 0.4f;  // como o facexlib

// gabarito FFHQ (facexlib, face_template × 512/512)
constexpr float kTemplate[5][2] = {
    {192.98138f, 239.94708f}, {318.90277f, 240.1936f}, {256.63416f, 314.01935f},
    {201.26117f, 371.41043f}, {313.08905f, 371.15118f}};

struct Face {
  float x0, y0, x1, y1, score;
  float pt[5][2];
};

// ------------------------------------------------------------ modelos
struct Cached {
  void* h = nullptr;
  std::string key;
};
Cached g_det, g_res;

void drop(Cached& c) {
  if (c.h) E.close(c.h);
  c = Cached{};
}

void* open_model(Cached& c, const char* param, const char* bin, int gpu, int threads) {
  std::string key = std::string(param) + "|" + bin + "|" + std::to_string(gpu) + "|" + std::to_string(threads);
  if (c.h && c.key == key) return c.h;
  drop(c);
  c.h = E.open(param, bin, nullptr, 0.f, gpu, threads);
  if (c.h) c.key = key;
  return c.h;
}

// Roda um modelo; se a placa falhar (memória, driver), tenta na CPU.
int run(Cached& c, const char* param, const char* bin, int& gpu, int threads, const float* in, int w, int h, int cin,
        float* out, int ow, int oh, int cout) {
  for (;;) {
    void* m = open_model(c, param, bin, gpu, threads);
    int rc = m ? E.run_ex(m, in, w, h, cin, out, ow, oh, cout) : -1;
    if (rc == 0 || gpu < 0) return rc;
    drop(c);
    gpu = -1;
  }
}

// ------------------------------------------------------------ amostragem
inline void bilinear(const uint8_t* rgba, int w, int h, float x, float y, float o[3]) {
  x = std::clamp(x, 0.f, (float)(w - 1));
  y = std::clamp(y, 0.f, (float)(h - 1));
  int x0 = (int)x, y0 = (int)y, x1 = std::min(x0 + 1, w - 1), y1 = std::min(y0 + 1, h - 1);
  float fx = x - x0, fy = y - y0;
  const uint8_t *a = rgba + ((size_t)y0 * w + x0) * 4, *b = rgba + ((size_t)y0 * w + x1) * 4,
                *c = rgba + ((size_t)y1 * w + x0) * 4, *d = rgba + ((size_t)y1 * w + x1) * 4;
  for (int k = 0; k < 3; ++k)
    o[k] = (a[k] * (1 - fx) + b[k] * fx) * (1 - fy) + (c[k] * (1 - fx) + d[k] * fx) * fy;
}

// Detector: foto reduzida (média por área) no canto superior esquerdo de um
// quadro 1024², BGR menos a média do treino (104, 117, 123), planar.
float detector_input(const uint8_t* rgba, int w, int h, std::vector<float>& in) {
  float s = (float)kDet / std::max(w, h);
  int rw = std::max(1, (int)std::lround(w * s)), rh = std::max(1, (int)std::lround(h * s));
  const size_t plane = (size_t)kDet * kDet;
  in.assign(plane * 3, 0.f);
  const float mean[3] = {104.f, 117.f, 123.f};  // B, G, R
  for (int c = 0; c < 3; ++c) std::fill(in.begin() + c * plane, in.begin() + (c + 1) * plane, -mean[c]);
  float inv = 1.f / s;
  for (int y = 0; y < rh; ++y) {
    float sy0 = y * inv, sy1 = std::min((float)h, (y + 1) * inv);
    for (int x = 0; x < rw; ++x) {
      float sx0 = x * inv, sx1 = std::min((float)w, (x + 1) * inv);
      float rgb[3] = {0, 0, 0};
      if (inv <= 1.f) {
        bilinear(rgba, w, h, (x + 0.5f) * inv - 0.5f, (y + 0.5f) * inv - 0.5f, rgb);
      } else {
        int ax = (int)sx0, bx = std::max(ax + 1, (int)std::ceil(sx1)), ay = (int)sy0,
            by = std::max(ay + 1, (int)std::ceil(sy1));
        bx = std::min(bx, w), by = std::min(by, h);
        int n = 0;
        for (int yy = ay; yy < by; ++yy)
          for (int xx = ax; xx < bx; ++xx, ++n) {
            const uint8_t* p = rgba + ((size_t)yy * w + xx) * 4;
            rgb[0] += p[0], rgb[1] += p[1], rgb[2] += p[2];
          }
        for (float& v : rgb) v /= std::max(1, n);
      }
      size_t i = (size_t)y * kDet + x;
      in[i] = rgb[2] - mean[0];
      in[plane + i] = rgb[1] - mean[1];
      in[2 * plane + i] = rgb[0] - mean[2];
    }
  }
  return s;
}

float iou(const Face& a, const Face& b) {
  float ix = std::max(0.f, std::min(a.x1, b.x1) - std::max(a.x0, b.x0));
  float iy = std::max(0.f, std::min(a.y1, b.y1) - std::max(a.y0, b.y0));
  float i = ix * iy, u = (a.x1 - a.x0) * (a.y1 - a.y0) + (b.x1 - b.x0) * (b.y1 - b.y0) - i;
  return u > 0 ? i / u : 0.f;
}

// Saída do detector: N×16 = [caixa(4), p_rosto, pontos(10), 0], na ordem das
// âncoras do RetinaFace (passos 8, 16, 32; dois tamanhos por posição).
std::vector<Face> decode(const std::vector<float>& o, float s, int w, int h) {
  std::vector<Face> all;
  const int steps[3] = {8, 16, 32};
  const int sizes[3][2] = {{16, 32}, {64, 128}, {256, 512}};
  size_t row = 0;
  for (int k = 0; k < 3; ++k) {
    int f = kDet / steps[k];
    for (int i = 0; i < f; ++i)
      for (int j = 0; j < f; ++j)
        for (int m = 0; m < 2; ++m, ++row) {
          const float* r = &o[row * 16];
          if (r[4] < kConf) continue;
          float pcx = (j + 0.5f) * steps[k], pcy = (i + 0.5f) * steps[k], pw = (float)sizes[k][m];
          float cx = pcx + r[0] * 0.1f * pw, cy = pcy + r[1] * 0.1f * pw;
          float bw = pw * std::exp(std::min(r[2] * 0.2f, 10.f)), bh = pw * std::exp(std::min(r[3] * 0.2f, 10.f));
          Face fc;
          fc.x0 = (cx - bw / 2) / s, fc.y0 = (cy - bh / 2) / s, fc.x1 = (cx + bw / 2) / s, fc.y1 = (cy + bh / 2) / s;
          fc.score = r[4];
          for (int p = 0; p < 5; ++p) {
            fc.pt[p][0] = (pcx + r[5 + 2 * p] * 0.1f * pw) / s;
            fc.pt[p][1] = (pcy + r[6 + 2 * p] * 0.1f * pw) / s;
          }
          all.push_back(fc);
        }
  }
  std::sort(all.begin(), all.end(), [](const Face& a, const Face& b) { return a.score > b.score; });
  std::vector<Face> keep;
  for (const Face& f : all) {
    bool dup = false;
    for (const Face& k : keep)
      if (iou(f, k) > kNms) {
        dup = true;
        break;
      }
    // fora da foto (a área preenchida do quadro) ou pequeno demais
    if (dup || f.x1 - f.x0 < 8 || f.y1 - f.y0 < 8 || f.x0 > w || f.y0 > h) continue;
    keep.push_back(f);
  }
  return keep;
}

// Semelhança por mínimos quadrados: q ≈ [c -d; d c]·p + t (pontos → gabarito).
struct Sim {
  float c, d, tx, ty;
  void apply(float x, float y, float& u, float& v) const {
    u = c * x - d * y + tx;
    v = d * x + c * y + ty;
  }
  Sim inverse() const {
    float n = c * c + d * d;
    Sim r{c / n, -d / n, 0, 0};
    r.tx = -(r.c * tx - r.d * ty);
    r.ty = -(r.d * tx + r.c * ty);
    return r;
  }
};

Sim estimate(const float p[5][2]) {
  float pmx = 0, pmy = 0, qmx = 0, qmy = 0;
  for (int i = 0; i < 5; ++i) pmx += p[i][0], pmy += p[i][1], qmx += kTemplate[i][0], qmy += kTemplate[i][1];
  pmx /= 5, pmy /= 5, qmx /= 5, qmy /= 5;
  float a = 0, b = 0, n = 0;
  for (int i = 0; i < 5; ++i) {
    float px = p[i][0] - pmx, py = p[i][1] - pmy, qx = kTemplate[i][0] - qmx, qy = kTemplate[i][1] - qmy;
    a += px * qx + py * qy;
    b += px * qy - py * qx;
    n += px * px + py * py;
  }
  Sim s{n > 0 ? a / n : 1.f, n > 0 ? b / n : 0.f, 0, 0};
  s.tx = qmx - (s.c * pmx - s.d * pmy);
  s.ty = qmy - (s.d * pmx + s.c * pmy);
  return s;
}

// Recorte alinhado 512² (planar RGB em [-1, 1]). Rosto grande na foto: média
// de várias amostras por pixel (sem serrilhado). Fora da foto: cinza do
// facexlib (135, 133, 132).
void crop(const uint8_t* rgba, int w, int h, const Sim& m, std::vector<float>& in) {
  Sim inv = m.inverse();
  float k = 1.f / std::sqrt(m.c * m.c + m.d * m.d);  // pixels da foto por pixel do recorte
  int n = std::clamp((int)std::ceil(k), 1, 4);
  const size_t plane = (size_t)kFace * kFace;
  in.resize(plane * 3);
  const float gray[3] = {135, 133, 132};
  for (int v = 0; v < kFace; ++v)
    for (int u = 0; u < kFace; ++u) {
      float acc[3] = {0, 0, 0};
      for (int sy = 0; sy < n; ++sy)
        for (int sx = 0; sx < n; ++sx) {
          float x, y, c[3];
          inv.apply(u + (sx + 0.5f) / n - 0.5f, v + (sy + 0.5f) / n - 0.5f, x, y);
          if (x < -0.5f || y < -0.5f || x > w - 0.5f || y > h - 0.5f) {
            for (int q = 0; q < 3; ++q) c[q] = gray[q];
          } else {
            bilinear(rgba, w, h, x, y, c);
          }
          for (int q = 0; q < 3; ++q) acc[q] += c[q];
        }
      size_t i = (size_t)v * kFace + u;
      for (int q = 0; q < 3; ++q) in[q * plane + i] = acc[q] / (n * n) / 127.5f - 1.f;
    }
}

// Máscara elíptica no espaço do recorte: 1 no rosto, borda suave até 0.
float mask_at(float u, float v) {
  float dx = (u - 256.f) / 236.f, dy = (v - 282.f) / 250.f;
  float r = std::sqrt(dx * dx + dy * dy);
  float t = std::clamp((1.f - r) / 0.22f, 0.f, 1.f);
  return t * t * (3 - 2 * t);
}

// Cola o rosto restaurado (planar [-1, 1]) de volta em `img`.
void paste(uint8_t* img, int w, int h, const Sim& m, const std::vector<float>& face, float strength) {
  Sim inv = m.inverse();
  float xs[4], ys[4];
  inv.apply(0, 0, xs[0], ys[0]);
  inv.apply(kFace, 0, xs[1], ys[1]);
  inv.apply(0, kFace, xs[2], ys[2]);
  inv.apply(kFace, kFace, xs[3], ys[3]);
  int x0 = std::max(0, (int)std::floor(*std::min_element(xs, xs + 4))),
      x1 = std::min(w, (int)std::ceil(*std::max_element(xs, xs + 4)) + 1),
      y0 = std::max(0, (int)std::floor(*std::min_element(ys, ys + 4))),
      y1 = std::min(h, (int)std::ceil(*std::max_element(ys, ys + 4)) + 1);
  const size_t plane = (size_t)kFace * kFace;
  for (int y = y0; y < y1; ++y)
    for (int x = x0; x < x1; ++x) {
      float u, v;
      m.apply((float)x, (float)y, u, v);
      if (u < 0 || v < 0 || u > kFace - 1 || v > kFace - 1) continue;
      float a = mask_at(u, v) * strength;
      if (a <= 0.f) continue;
      int iu = std::min((int)u, kFace - 2), iv = std::min((int)v, kFace - 2);
      float fu = u - iu, fv = v - iv;
      uint8_t* p = img + ((size_t)y * w + x) * 4;
      for (int c = 0; c < 3; ++c) {
        const float* f = &face[c * plane];
        size_t i = (size_t)iv * kFace + iu;
        float val = (f[i] * (1 - fu) + f[i + 1] * fu) * (1 - fv) + (f[i + kFace] * (1 - fu) + f[i + kFace + 1] * fu) * fv;
        val = (std::clamp(val, -1.f, 1.f) + 1.f) * 127.5f;
        p[c] = (uint8_t)std::clamp((int)std::lround(p[c] + (val - p[c]) * a), 0, 255);
      }
    }
}

}  // namespace

extern "C" {

int fl_faces_available(void) { return fl::ai::load(2) ? 1 : 0; }

void fl_faces_release(void) {
  if (fl::ai::dir().empty()) return;
  std::lock_guard<std::mutex> lk(fl::ai::run_lock);
  drop(g_det);
  drop(g_res);
}

int fl_faces_restore(uint8_t* rgba, int32_t w, int32_t h, const FlFacesOptions* o, FlUpscaleProgress progress,
                     void* user, FlFacesInfo* info) {
  if (info) std::memset(info, 0, sizeof *info);
  if (!rgba || !o || !o->det_param || !o->det_bin || !o->res_param || !o->res_bin || w <= 0 || h <= 0) {
    fl::set_error("parâmetros inválidos");
    return -1;
  }
  if (!fl::ai::load(2)) {
    fl::set_error(fl::ai::why());
    return -3;
  }
  float strength = std::clamp(o->strength, 0.f, 1.f);
  int threads = o->threads > 0 ? o->threads : 0;
  std::lock_guard<std::mutex> lk(fl::ai::run_lock);
  if (o->gpu == -2) E.gpu_disable();
  std::vector<fl::ai::Device> ds = fl::ai::devices();
  int gpu = o->gpu == -2 ? -1 : o->gpu >= 0 ? o->gpu : fl::ai::pick_gpu(ds);
  if (gpu >= (int)ds.size()) gpu = fl::ai::pick_gpu(ds);

  // 1. detecção (o detector é pequeno: roda na CPU, sem disputar a placa)
  std::vector<float> in, out;
  float s = detector_input(rgba, w, h, in);
  const int rows = 2 * ((kDet / 8) * (kDet / 8) + (kDet / 16) * (kDet / 16) + (kDet / 32) * (kDet / 32));
  out.resize((size_t)rows * 16);
  int det_gpu = -1;
  int rc = run(g_det, o->det_param, o->det_bin, det_gpu, threads, in.data(), kDet, kDet, 3, out.data(), 16, rows, 1);
  if (rc != 0) {
    fl::set_error("não foi possível rodar o detector de rostos (" + fl::file_name_of(o->det_param) + ")");
    return -1;
  }
  std::vector<Face> faces = decode(out, s, w, h);
  if (info) info->faces = (int32_t)faces.size();
  if (progress && !progress(user, faces.empty() ? 1.0 : 0.05)) return 1;

  // 2-4. cada rosto, do original (rostos vizinhos não se contaminam)
  std::vector<uint8_t> src(rgba, rgba + (size_t)w * h * 4);
  std::vector<float> face((size_t)kFace * kFace * 3);
  int done = 0;
  for (const Face& f : faces) {
    Sim m = estimate(f.pt);
    crop(src.data(), w, h, m, in);
    rc = run(g_res, o->res_param, o->res_bin, gpu, threads, in.data(), kFace, kFace, 3, face.data(), kFace, kFace, 3);
    if (rc != 0) {
      fl::set_error(rc == -2 ? "memória insuficiente para restaurar os rostos"
                             : "não foi possível rodar o modelo de rostos (" + fl::file_name_of(o->res_param) + ")");
      return rc == -2 ? -2 : -1;
    }
    paste(rgba, w, h, m, face, strength);
    ++done;
    if (info) info->restored = done;
    if (progress && !progress(user, 0.05 + 0.95 * done / faces.size())) return 1;
  }
  if (info) fl::copy_str(info->device, sizeof info->device, fl::ai::device_name(gpu, ds, threads));
  return 0;
}

}  // extern "C"
