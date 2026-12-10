// Ampliação de imagens com IA (super-resolução).
//
// A rede neural roda no motor engine-upscale (core/upscale/engine.cpp, ncnn),
// carregado só quando usado. Aqui fica o resto do trabalho:
//  * divisão em blocos com margem: cada bloco é processado com alguns pixels
//    de contexto a mais de cada lado, que são descartados — sem emendas;
//  * escala final qualquer entre 1× e a do modelo: a saída do modelo (4×) é
//    reduzida com Lanczos-3 dentro de cada bloco, então a imagem 4× inteira
//    nunca existe na memória;
//  * transparência: as cores sob pixels totalmente transparentes são
//    preenchidas com as vizinhas (sem halos escuros nas bordas) e o canal alfa
//    é ampliado à parte (bicúbico);
//  * placa de vídeo com pouca memória: o bloco diminui e, no limite, volta
//    para a CPU.
#include <algorithm>
#include <atomic>
#include <cmath>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include "common.hpp"
#include "filume_core.h"

#ifndef _WIN32
#include <dlfcn.h>
#endif

namespace {

struct Api {
  int (*version)() = nullptr;
  int (*gpu_count)() = nullptr;
  int (*gpu_info)(int, char*, int, uint32_t*, int*) = nullptr;
  int (*cpu_threads)() = nullptr;
  void (*gpu_disable)() = nullptr;
  void* (*open)(const char*, const char*, const char*, float, int, int) = nullptr;
  int (*run)(void*, const float*, int, int, float*, int) = nullptr;
  void (*close)(void*) = nullptr;
} E;

std::mutex g_load;
bool g_ready = false;
std::string g_dir, g_why;

#ifdef _WIN32
const char* kLib = "filume_upscale.dll";
#else
const char* kLib = "libfilume_upscale.so";
#endif

void* open_lib(const std::string& path) {
#ifdef _WIN32
  std::wstring w = fl::widen(path);
  return (void*)LoadLibraryExW(w.c_str(), nullptr, LOAD_WITH_ALTERED_SEARCH_PATH);
#else
  return dlopen(path.c_str(), RTLD_NOW | RTLD_LOCAL);
#endif
}
void* sym(void* lib, const char* name) {
#ifdef _WIN32
  return (void*)GetProcAddress((HMODULE)lib, name);
#else
  return dlsym(lib, name);
#endif
}

std::vector<std::string> dirs() {
  std::vector<std::string> d;
  if (const char* env = std::getenv("FILUME_UPSCALE")) d.emplace_back(env);
  d.push_back(fl::join(fl::join(fl::exe_dir(), "engines"), "upscale"));
  d.push_back(fl::exe_dir());
  return d;
}

bool load_library() {
  std::lock_guard<std::mutex> lk(g_load);
  if (g_ready) return true;  // só o sucesso fica guardado: o motor pode ser instalado com o app aberto
  g_why = "o motor de ampliação (engine-upscale) não está instalado";
  for (const auto& dir : dirs()) {
    std::string path = fl::join(dir, kLib);
    if (!fl::file_exists(path)) continue;
    void* lib = open_lib(path);
    if (!lib) {
#ifdef _WIN32
      g_why = "não foi possível carregar " + path + " (erro " + std::to_string(GetLastError()) + ")";
#else
      g_why = std::string("não foi possível carregar ") + path + ": " + dlerror();
#endif
      continue;
    }
    bool ok = true;
    auto get = [&](auto& fn, const char* name) {
      fn = reinterpret_cast<std::remove_reference_t<decltype(fn)>>(sym(lib, name));
      if (!fn) ok = false;
    };
    get(E.version, "flu_version");
    get(E.gpu_count, "flu_gpu_count");
    get(E.gpu_info, "flu_gpu_info");
    get(E.cpu_threads, "flu_cpu_threads");
    get(E.open, "flu_open");
    get(E.run, "flu_run");
    get(E.close, "flu_close");
    get(E.gpu_disable, "flu_gpu_disable");
    if (!ok || E.version() != 1) {
      g_why = "o motor " + path + " não é compatível com esta versão";
      continue;
    }
    g_dir = dir;
    g_ready = true;
    return true;
  }
  return false;
}

struct Device {
  int index, type;
  uint32_t heap_mb;
  std::string name;
};

std::vector<Device> devices() {
  std::vector<Device> v;
  int n = E.gpu_count();
  for (int i = 0; i < n; ++i) {
    char name[256] = {0};
    uint32_t heap = 0;
    int type = 3;
    if (E.gpu_info(i, name, sizeof name, &heap, &type) == 0) v.push_back({i, type, heap, name});
  }
  return v;
}

// Placa automática: dedicada > integrada > virtual; Vulkan por software
// (llvmpipe/SwiftShader) é mais lento que o ncnn direto na CPU.
int pick_gpu(const std::vector<Device>& ds) {
  int best = -1, score = 0;
  for (const auto& d : ds) {
    int s = d.type == 0 ? 3 : d.type == 1 ? 2 : d.type == 2 ? 1 : 0;
    if (s > score) score = s, best = d.index;
  }
  return best;
}

// Modelo aberto, guardado entre chamadas (a prévia chama várias vezes).
std::mutex g_run;
struct Cached {
  void* h = nullptr;
  std::string key;
} g_model;

void drop_model() {
  if (g_model.h) E.close(g_model.h);
  g_model = Cached{};
}

void* model_for(const FlUpscaleOptions& o, int gpu, int threads) {
  std::string key = std::string(o.param) + "|" + o.bin + "|" + (o.bin2 ? o.bin2 : "") + "|" +
                    std::to_string(o.bin2 ? o.mix : 0.f) + "|" + std::to_string(gpu) + "|" + std::to_string(threads);
  if (g_model.h && g_model.key == key) return g_model.h;
  drop_model();
  g_model.h = E.open(o.param, o.bin, o.bin2, o.bin2 ? o.mix : 0.f, gpu, threads);
  if (g_model.h) g_model.key = key;
  return g_model.h;
}

// Modelo "pesado" (RRDB, ~17 MB+ de pesos) ou leve (compacto, ~5 MB).
bool heavy_model(const char* bin) { return fl::file_size(bin) > 8u * 1024 * 1024; }

int auto_tile(bool heavy, int gpu, const std::vector<Device>& ds) {
  if (gpu < 0) return heavy ? 192 : 256;
  uint32_t heap = 0;
  for (const auto& d : ds)
    if (d.index == gpu) heap = d.heap_mb;
  // mesmos degraus do realesrgan-ncnn-vulkan, mais folga para o modelo leve
  if (heap > 1900) return heavy ? 200 : 400;
  if (heap > 550) return heavy ? 100 : 200;
  if (heap > 190) return heavy ? 64 : 100;
  return 32;
}

// ---------------------------------------------------------------- reamostragem

double lanczos3(double x) {
  x = std::fabs(x);
  if (x < 1e-9) return 1.0;
  if (x >= 3.0) return 0.0;
  const double pi = 3.14159265358979323846;
  return 3.0 * std::sin(pi * x) * std::sin(pi * x / 3.0) / (pi * pi * x * x);
}

// Coeficientes de um eixo: para cada pixel de destino t em [t0, t1), as
// amostras (índices globais na imagem fonte de tamanho n) e pesos.
struct Taps {
  std::vector<int> first, count;  // por destino
  std::vector<int> idx;
  std::vector<float> w;
  int lo = 0, hi = -1;  // menor e maior índice fonte usados
};

// Redução (dst <= src) com Lanczos-3; dst == src é a identidade.
Taps taps_down(int src, int dst, int t0, int t1) {
  Taps T;
  T.lo = src;
  double f = (double)dst / src;  // <= 1
  for (int t = t0; t < t1; ++t) {
    T.first.push_back((int)T.idx.size());
    if (dst == src) {
      T.idx.push_back(t);
      T.w.push_back(1.f);
    } else {
      double u = (t + 0.5) / f - 0.5, r = 3.0 / f;
      int a = (int)std::floor(u - r) + 1, b = (int)std::floor(u + r);
      double sum = 0;
      size_t base = T.w.size();
      for (int i = a; i <= b; ++i) {
        double k = lanczos3((i - u) * f);
        if (k == 0) continue;
        T.idx.push_back(std::clamp(i, 0, src - 1));
        T.w.push_back((float)k);
        sum += k;
      }
      for (size_t k = base; k < T.w.size(); ++k) T.w[k] = (float)(T.w[k] / sum);
    }
    T.count.push_back((int)T.idx.size() - T.first.back());
  }
  for (int i : T.idx) T.lo = std::min(T.lo, i), T.hi = std::max(T.hi, i);
  return T;
}

// Ampliação bicúbica (Catmull-Rom) de um canal: usada para o alfa.
double cubic(double x) {
  x = std::fabs(x);
  if (x < 1) return 1.5 * x * x * x - 2.5 * x * x + 1;
  if (x < 2) return -0.5 * x * x * x + 2.5 * x * x - 4 * x + 2;
  return 0;
}

void upscale_channel(const uint8_t* src, int w, int h, int stride, uint8_t* dst, int W, int H, int dstride) {
  auto axis = [](int n, int N, std::vector<int>& idx, std::vector<float>& wt) {
    idx.resize((size_t)N * 4);
    wt.resize((size_t)N * 4);
    for (int t = 0; t < N; ++t) {
      double u = (t + 0.5) * n / N - 0.5;
      int a = (int)std::floor(u) - 1;
      double sum = 0;
      for (int k = 0; k < 4; ++k) sum += cubic(u - (a + k));
      for (int k = 0; k < 4; ++k) {
        idx[t * 4 + k] = std::clamp(a + k, 0, n - 1);
        wt[t * 4 + k] = (float)(cubic(u - (a + k)) / sum);
      }
    }
  };
  std::vector<int> ix, iy;
  std::vector<float> wx, wy;
  axis(w, W, ix, wx);
  axis(h, H, iy, wy);
  std::vector<float> rows((size_t)W * h);
  for (int y = 0; y < h; ++y)
    for (int x = 0; x < W; ++x) {
      float s = 0;
      for (int k = 0; k < 4; ++k) s += wx[x * 4 + k] * src[(size_t)y * stride + (size_t)ix[x * 4 + k] * 4];
      rows[(size_t)y * W + x] = s;
    }
  for (int y = 0; y < H; ++y)
    for (int x = 0; x < W; ++x) {
      float s = 0;
      for (int k = 0; k < 4; ++k) s += wy[y * 4 + k] * rows[(size_t)iy[y * 4 + k] * W + x];
      dst[(size_t)y * dstride + (size_t)x * 4] = (uint8_t)std::clamp((int)std::lround(s), 0, 255);
    }
}

// Preenche a cor dos pixels totalmente transparentes com a média ponderada
// das vizinhas (pirâmide "push-pull"): a rede não vê bordas pretas/brancas
// falsas em volta de recortes, que viram halos depois de ampliar.
std::vector<uint8_t> bleed_colors(const uint8_t* rgba, int w, int h) {
  struct Level {
    int w, h;
    std::vector<float> c;  // r,g,b,peso
  };
  std::vector<Level> L;
  L.push_back({w, h, std::vector<float>((size_t)w * h * 4)});
  for (size_t i = 0; i < (size_t)w * h; ++i) {
    float a = rgba[i * 4 + 3] / 255.f;
    float wt = a > 0 ? 1.f : 0.f;
    for (int c = 0; c < 3; ++c) L[0].c[i * 4 + c] = rgba[i * 4 + c] * wt;
    L[0].c[i * 4 + 3] = wt;
  }
  while (L.back().w > 1 || L.back().h > 1) {
    const Level& p = L.back();
    Level q{(p.w + 1) / 2, (p.h + 1) / 2, {}};
    q.c.assign((size_t)q.w * q.h * 4, 0.f);
    for (int y = 0; y < p.h; ++y)
      for (int x = 0; x < p.w; ++x) {
        const float* s = &p.c[((size_t)y * p.w + x) * 4];
        float* d = &q.c[((size_t)(y / 2) * q.w + x / 2) * 4];
        for (int c = 0; c < 4; ++c) d[c] += s[c];
      }
    L.push_back(std::move(q));
  }
  // de cima para baixo: onde não há peso, herda a cor (média) do nível acima
  for (int l = (int)L.size() - 2; l >= 0; --l) {
    Level& p = L[l];
    const Level& q = L[l + 1];
    for (int y = 0; y < p.h; ++y)
      for (int x = 0; x < p.w; ++x) {
        float* d = &p.c[((size_t)y * p.w + x) * 4];
        if (d[3] > 0) continue;
        const float* s = &q.c[((size_t)(y / 2) * q.w + x / 2) * 4];
        if (s[3] <= 0) continue;
        for (int c = 0; c < 3; ++c) d[c] = s[c] / s[3];
        d[3] = 1.f;
      }
    // normaliza este nível (para servir de fonte ao de baixo)
    if (l > 0)
      for (size_t i = 0; i < (size_t)p.w * p.h; ++i) {
        float* d = &p.c[i * 4];
        if (d[3] > 0 && d[3] != 1.f) {
          for (int c = 0; c < 3; ++c) d[c] /= d[3];
          d[3] = 1.f;
        }
      }
  }
  std::vector<uint8_t> out((size_t)w * h * 3);
  for (size_t i = 0; i < (size_t)w * h; ++i) {
    if (rgba[i * 4 + 3] > 0) {
      for (int c = 0; c < 3; ++c) out[i * 3 + c] = rgba[i * 4 + c];
    } else {
      const float* d = &L[0].c[i * 4];
      for (int c = 0; c < 3; ++c) out[i * 3 + c] = (uint8_t)std::clamp((int)std::lround(d[c]), 0, 255);
    }
  }
  return out;
}

struct Job {
  const uint8_t* rgb = nullptr;  // fonte de cor: rgba (passo 4) ou cópia preenchida (passo 3)
  int step = 4;
  int w = 0, h = 0, W = 0, H = 0, s = 4;
  uint8_t* out = nullptr;
  FlUpscaleProgress progress = nullptr;
  void* user = nullptr;
};

// Processa a imagem com blocos de lado `tile` (pixels de entrada). Cada bloco
// recebe `pad` pixels de contexto que são descartados, e blocos vizinhos se
// sobrepõem em `overlap` pixels com transição linear: as pequenas diferenças
// entre blocos (o campo receptivo das redes RRDB é grande) somem sem linha.
// 0 ok · 1 cancelado · -2 sem memória · -1 erro.
int run_tiles(const Job& j, void* model, int tile, int pad, int overlap, int* ntiles) {
  const int s = j.s, w = j.w, h = j.h, W = j.W, H = j.H;
  const int nx = (w + tile - 1) / tile, ny = (h + tile - 1) / tile;
  // sobreposição no destino (metade para cada lado da divisa)
  const int ox_t = (int)std::lround((double)overlap * W / w), oy_t = (int)std::lround((double)overlap * H / h);
  std::vector<float> in, res, rows;
  int done = 0;
  for (int ty = 0; ty < ny; ++ty) {
    int y0 = ty * tile, y1 = std::min(h, y0 + tile);
    int Y0 = (int)((int64_t)y0 * H / h), Y1 = (int)((int64_t)y1 * H / h);
    int Y0e = ty > 0 ? std::max(0, Y0 - oy_t) : Y0, Y1e = ty < ny - 1 ? std::min(H, Y1 + oy_t) : Y1;
    if (Y1e <= Y0e) {
      done += nx;
      continue;
    }
    Taps TY = taps_down(h * s, H, Y0e, Y1e);
    for (int tx = 0; tx < nx; ++tx) {
      int x0 = tx * tile, x1 = std::min(w, x0 + tile);
      int X0 = (int)((int64_t)x0 * W / w), X1 = (int)((int64_t)x1 * W / w);
      int X0e = tx > 0 ? std::max(0, X0 - ox_t) : X0, X1e = tx < nx - 1 ? std::min(W, X1 + ox_t) : X1;
      if (X1e > X0e) {
        Taps TX = taps_down(w * s, W, X0e, X1e);
        // região de entrada: o que a reamostragem usa + margem de contexto
        int rx0 = TX.lo / s - pad, rx1 = TX.hi / s + 1 + pad;
        int ry0 = TY.lo / s - pad, ry1 = TY.hi / s + 1 + pad;
        int rw = rx1 - rx0, rh = ry1 - ry0;
        in.resize((size_t)rw * rh * 3);
        size_t plane = (size_t)rw * rh;
        for (int y = 0; y < rh; ++y) {
          int sy = std::clamp(ry0 + y, 0, h - 1);
          for (int x = 0; x < rw; ++x) {
            int sx = std::clamp(rx0 + x, 0, w - 1);
            const uint8_t* p = j.rgb + ((size_t)sy * w + sx) * j.step;
            size_t o = (size_t)y * rw + x;
            in[o] = p[0] * (1.f / 255.f);
            in[plane + o] = p[1] * (1.f / 255.f);
            in[2 * plane + o] = p[2] * (1.f / 255.f);
          }
        }
        int ow = rw * s, oh = rh * s;
        res.resize((size_t)ow * oh * 3);
        int rc = E.run(model, in.data(), rw, rh, res.data(), s);
        if (rc != 0) return rc == -2 ? -2 : -1;
        // reamostra: horizontal (linhas usadas), depois vertical
        int gx = rx0 * s, gy0 = ry0 * s;  // origem global (escala do modelo) do resultado
        int cols = X1e - X0e, lines = TY.hi - TY.lo + 1;
        rows.resize((size_t)lines * cols * 3);
        size_t oplane = (size_t)ow * oh;
        for (int l = 0; l < lines; ++l) {
          int ly = TY.lo + l - gy0;
          for (int c = 0; c < cols; ++c) {
            float acc[3] = {0, 0, 0};
            for (int k = 0; k < TX.count[c]; ++k) {
              int t = TX.first[c] + k;
              size_t o = (size_t)ly * ow + (TX.idx[t] - gx);
              float wt = TX.w[t];
              acc[0] += wt * res[o];
              acc[1] += wt * res[oplane + o];
              acc[2] += wt * res[2 * oplane + o];
            }
            float* d = &rows[((size_t)l * cols + c) * 3];
            d[0] = acc[0], d[1] = acc[1], d[2] = acc[2];
          }
        }
        // faixas de transição com os blocos já escritos (esquerda e acima)
        const int zx = X0 + ox_t, zy = Y0 + oy_t;
        for (int r = 0; r < Y1e - Y0e; ++r) {
          int Y = Y0e + r;
          float b = (ty > 0 && Y < zy) ? (float)((Y - Y0e + 0.5) / (zy - Y0e)) : 1.f;
          uint8_t* dst = j.out + ((size_t)Y * W + X0e) * 4;
          for (int c = 0; c < cols; ++c) {
            int X = X0e + c;
            float a = (tx > 0 && X < zx) ? (float)((X - X0e + 0.5) / (zx - X0e)) : 1.f;
            float wnew = a * b;
            float acc[3] = {0, 0, 0};
            for (int k = 0; k < TY.count[r]; ++k) {
              int t = TY.first[r] + k;
              const float* sp = &rows[((size_t)(TY.idx[t] - TY.lo) * cols + c) * 3];
              float wt = TY.w[t];
              acc[0] += wt * sp[0];
              acc[1] += wt * sp[1];
              acc[2] += wt * sp[2];
            }
            for (int ch = 0; ch < 3; ++ch) {
              float v = std::clamp(acc[ch] * 255.f, 0.f, 255.f);
              if (wnew < 1.f) v = dst[c * 4 + ch] * (1.f - wnew) + v * wnew;
              dst[c * 4 + ch] = (uint8_t)std::lround(v);
            }
            dst[c * 4 + 3] = 255;
          }
        }
      }
      ++done;
      if (ntiles) *ntiles = done;
      if (j.progress && !j.progress(j.user, (double)done / (nx * ny))) return 1;
    }
  }
  return 0;
}

}  // namespace

int fl_upscale_available(void) { return load_library() ? 1 : 0; }

char* fl_upscale_engine(void) {
  if (!load_library()) {
    fl::set_error(g_why);
    return nullptr;
  }
  return fl::dup_cstr(g_dir);
}

char* fl_upscale_devices(void) {
  if (!load_library()) {
    fl::set_error(g_why);
    return nullptr;
  }
  std::string s;
  for (const auto& d : devices())
    s += std::to_string(d.index) + "\t" + std::to_string(d.type) + "\t" + std::to_string(d.heap_mb) + "\t" + d.name + "\n";
  return fl::dup_cstr(s);
}

void fl_upscale_release(void) {
  if (!g_ready) return;
  std::lock_guard<std::mutex> lk(g_run);
  drop_model();
}

int fl_upscale_rgba(const uint8_t* rgba, int32_t w, int32_t h, const FlUpscaleOptions* o, uint8_t* out,
                    FlUpscaleProgress progress, void* user, FlUpscaleInfo* info) {
  if (!rgba || !o || !out || !o->param || !o->bin || w <= 0 || h <= 0) {
    fl::set_error("parâmetros inválidos");
    return -1;
  }
  const int s = o->model_scale > 0 ? o->model_scale : 4;
  if (o->out_w < w || o->out_h < h || (int64_t)o->out_w > (int64_t)w * s || (int64_t)o->out_h > (int64_t)h * s) {
    fl::set_error("tamanho final fora do alcance do modelo (de 1× a " + std::to_string(s) + "×)");
    return -1;
  }
  if (!load_library()) {
    fl::set_error(g_why);
    return -3;
  }
  std::lock_guard<std::mutex> lk(g_run);
  if (o->gpu == -2) E.gpu_disable();  // só CPU: nem inicia o Vulkan
  std::vector<Device> ds = devices();
  int gpu = o->gpu == -2 ? -1 : o->gpu >= 0 ? o->gpu : pick_gpu(ds);
  if (gpu >= (int)ds.size()) gpu = pick_gpu(ds);
  int threads = o->threads > 0 ? o->threads : 0;
  bool heavy = heavy_model(o->bin);
  int tile = o->tile > 0 ? o->tile : auto_tile(heavy, gpu, ds);
  // contexto descartado de cada lado do bloco e sobreposição com transição
  // (pixels de entrada): medido contra a imagem inteira de uma vez, as
  // divisas ficam invisíveis (tools/upscale/README.md)
  int pad = 12, overlap = 8;
  if (const char* e = std::getenv("FILUME_UPSCALE_PAD")) pad = std::max(0, std::atoi(e));
  if (const char* e = std::getenv("FILUME_UPSCALE_OVERLAP")) overlap = std::max(0, std::atoi(e));

  // transparência
  bool alpha = false;
  for (size_t i = 0; i < (size_t)w * h && !alpha; ++i) alpha = rgba[i * 4 + 3] != 255;
  std::vector<uint8_t> filled;
  Job j;
  j.w = w, j.h = h, j.W = o->out_w, j.H = o->out_h, j.s = s, j.out = out;
  j.progress = progress, j.user = user;
  if (alpha) {
    filled = bleed_colors(rgba, w, h);
    j.rgb = filled.data(), j.step = 3;
  } else {
    j.rgb = rgba, j.step = 4;
  }

  int ntiles = 0, rc = -1;
  for (;;) {
    void* model = model_for(*o, gpu, threads);
    if (!model) {
      if (gpu >= 0) {  // placa recusou (driver/memória): tenta a CPU
        gpu = -1;
        tile = o->tile > 0 ? o->tile : auto_tile(heavy, gpu, ds);
        continue;
      }
      fl::set_error("não foi possível abrir o modelo de IA (" + fl::file_name_of(o->param) + ")");
      return -1;
    }
    rc = run_tiles(j, model, tile, pad, overlap, &ntiles);
    if (rc != -2 && rc != -1) break;
    if (rc == -1 && gpu < 0) break;
    // sem memória (ou falha na placa): bloco menor; no limite, CPU
    if (gpu >= 0 && (rc == -1 || tile <= 32)) {
      drop_model();
      gpu = -1;
      tile = auto_tile(heavy, gpu, ds);
    } else if (tile > 32) {
      tile /= 2;
    } else {
      break;
    }
    if (progress && !progress(user, 0.0)) {
      rc = 1;
      break;
    }
  }
  if (rc == -2 || rc == -1) {
    fl::set_error(rc == -2 ? "memória insuficiente para ampliar esta imagem" : "falha no motor de IA");
    return rc == -2 ? -2 : -1;
  }
  if (rc == 1) return 1;
  if (alpha) upscale_channel(rgba + 3, w, h, w * 4, out + 3, o->out_w, o->out_h, o->out_w * 4);

  if (info) {
    std::string dev;
    if (gpu >= 0) {
      for (const auto& d : ds)
        if (d.index == gpu) dev = d.name;
    } else {
      int n = E.cpu_threads();
      dev = "CPU (" + std::to_string(threads > 0 ? threads : n) + " núcleos)";
    }
    fl::copy_str(info->device, sizeof info->device, dev);
    info->gpu = gpu;
    info->tile = tile;
    info->tiles = ntiles;
  }
  return 0;
}
